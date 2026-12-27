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
  terminal refusal, or the retention window expires);
* a job has a claim (`cloud-claims/`) from the moment it has its place, before its unit starts, until
  nothing of its task is left. When a unit has died, `recover` ends the task's container, removes its
  folders and reports it as failed;
* the worker's first act is to take its job out of the spool. A job that has a claim and is still
  spooled has therefore never begun. If its unit was asked for and failed, `recover` ends the task
  with that; otherwise it waits again, in its old place;
* a task that is ended while a worker may still begin it is taken from that worker first: the job is
  renamed to `<task_id>.ended`, which only works while the worker has not taken it. The task is
  reported after that, and the file stays until no worker can begin the task any more;
* a file is removed as no job, claim or report only once it was read. While something of a task
  cannot be read, nothing is decided about the task: it is not started, not ended, not given up.
"""

import asyncio
import contextlib
import json
import os
import secrets
import subprocess
import sys
import time
from collections.abc import Callable, Mapping
from pathlib import Path
from typing import Any, Final

from dreamference.admin.jobs import (
    ENDED_UNIT_STATES,
    FINAL_STATES,
    STATE_DONE,
    STATE_FAILED,
    STATE_INTERRUPTED,
    UNIT_ACTIVE,
    UNIT_FAILED,
    UNIT_UNKNOWN,
    AdminJobs,
)
from dreamference.config.ports import DEFAULT_MODEL_PORT
from dreamference.node.agent_runs.agent_run import AgentRun
from dreamference.node.agent_runs.job_records import JobRecords
from dreamference.node.agent_runs.live_runs import CLOUD, LiveRuns
from dreamference.node.agent_runs.primary_runs import RUN_MEMORY, PrimaryRuns
from dreamference.node.agent_runs.run_queue import AgentRunQueue
from dreamference.node.node_serve import NodeServe
from dreamference.remote.cloud_node_job import COMPLETED, FAILED, NodeJob
from dreamference.remote.cloud_private_files import (
    dir_names,
    load_json_at,
    open_private_dir,
    unlink_at,
    write_at,
)
from dreamference.remote.cloud_task_check import before_claim
from dreamference.remote.cloud_task_claim import Claim
from dreamference.remote.cloud_task_claims import TaskClaims
from dreamference.remote.cloud_task_diffs import KeptDiffs
from dreamference.remote.cloud_task_isolation import Isolation
from dreamference.remote.cloud_task_rules import ID_RE
from dreamference.remote.cloud_task_sandbox import MODEL_ENDPOINT, TASK_ENDPOINT, Sandbox
from dreamference.remote.cloud_task_step import subprocess_step
from dreamference.remote.cloud_task_storage import DISK_FULL, Storage
from dreamference.remote.cloud_task_worker import TaskWorker, clear_containers
from dreamference.vllm_server.model_gate_cloud import (
    ENDED,
    JOB_KEYS,
    JOB_LIMIT_S,
    LOCAL_NODE,
    LOCAL_REPORTS_DIR,
    MODEL_TOKEN,
    NO_PLACE,
    NO_WORKER,
    OPTIONAL_JOB_KEYS,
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
LOOPBACK: Final[str] = "127.0.0.1"
CONSUMER_DIR: Final[str] = "cloud-consumer"
CONSUMER_LOCK: Final[str] = "lock"
JSON_SUFFIX: Final[str] = ".json"
POST_METHOD: Final[str] = "POST"
HTTP_OK: Final[int] = 200
HTTP_BAD: Final[int] = 400
# The primary keeps no such task, or it has ended there.
TASK_GONE: Final[frozenset[int]] = frozenset({404, 409})
# It is open there. A primary of an earlier version does not know the words about a start and answers
# 400, but only after it has checked that the task still runs.
TASK_OPEN: Final[frozenset[int]] = frozenset({HTTP_OK, HTTP_BAD})
REPORTS_MAX: Final[int] = 64
KEEP_DAYS: Final[int] = 7
REPORT_KEEP_S: Final[float] = KEEP_DAYS * 86400.0
JOB_DOC_LIMIT: Final[int] = 256 * 1024
NANOSECONDS: Final[float] = 1e9
TERMINAL_STATUSES: Final[frozenset[int]] = frozenset({200, 400, 404, 409})
SYSTEM_ADMIN: Final[dict[str, str]] = {"id": "system", "username": "cloud-task"}
# How long a finished task's worker holds a result it can neither store nor deliver: until the
# primary has ended the task for its time.
HANDOVER_LIMIT_S: Final[float] = JOB_LIMIT_S
HANDOVER_RETRY_S: Final[float] = 10.0
# How long a node's worker asks its primary whether its task may begin: a restart takes less.
START_ANSWER_LIMIT_S: Final[float] = 600.0
START_ANSWER_RETRY_S: Final[float] = 10.0
# A primary of an earlier version ends a task whose hand-over got no answer within a few seconds, and
# refuses the words about a start until then as for any other task: later than this, the refusal tells.
EARLIER_HAND_OVER_S: Final[float] = 30.0
RESULT_FIELD: Final[str] = "result"  # of an `AdminJobs` record whose worker came to its end
NOTE_FIELD: Final[str] = "note"  # of one that failed otherwise once its unit was asked for: why
NO_UNIT: Final[str] = "The node could not start the job unit."
WORKER_DIED: Final[str] = (
    "The task's worker stopped before it finished: the primary restarted, or the task reached its "
    "memory or time limit. Start the task again."
)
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


def _placement(state_dir: Path) -> tuple[str | None, Config | None]:
    """This machine's role and placement; no file is a primary with no nodes, a bad one is None."""
    placement = GatePlacement(str(state_dir))
    config = placement.config()
    if config is None:
        return (None if placement.unusable else PRIMARY), None
    return config.role, config


def _gate_address(state_dir: Path) -> tuple[str, int] | None:
    """The gate a task's model calls go to: this machine's own, which only a primary may use."""
    return (LOOPBACK, DEFAULT_MODEL_PORT) if _placement(state_dir)[0] == PRIMARY else None


def default_node_job(state_dir: Path, jobs_root: Path, runtime: str = "") -> NodeJob:
    """Construct the node's isolated `NodeJob` runner for `state_dir` and `jobs_root`.

    Args:
        state_dir: The gate's state folder (`placement.json`).
        jobs_root: Root directory where per-task spaces are created.
        runtime: The container runtime the task was claimed with; empty for any.

    Returns:
        NodeJob: Isolated runner failing closed where network or host isolation is missing.
    """
    if not sys.platform.startswith("linux"):
        isolation = Isolation(str(jobs_root), lambda _name: True, lambda _name: None)
        return NodeJob(isolation, Sandbox(), subprocess_step)
    gate = _gate_address(state_dir)
    if gate is None:
        nowhere = Isolation(str(jobs_root), lambda _name: False, lambda _name: None)
        return NodeJob(nowhere, Sandbox(), subprocess_step)
    worker = TaskWorker(gate, jobs_root, runtime)
    sandbox = Sandbox(model_env={MODEL_ENDPOINT: TASK_ENDPOINT}, worker=worker)
    isolation = Isolation(str(jobs_root), worker.start, worker.stop)
    return NodeJob(isolation, sandbox, subprocess_step)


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
        try:
            store = CloudTasks(str(state_dir)).store_dir()
        except OSError:
            return 0  # the next pass tries again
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


def _prune_reports_at(dfd: int, now: float) -> int:
    """Drop expired or malformed report files inside `dfd` and return the live count.

    One that cannot be read now may be a good one: it stays, and counts.
    """
    live = 0
    for name in dir_names(dfd):
        if not name.endswith(JSON_SUFFIX):
            continue
        try:
            doc = load_json_at(dfd, name, REPORT_BODY_LIMIT)
        except OSError:
            live += 1
            continue
        if doc is None or not _envelope_ok(doc) or now - float(doc["created_at"]) > REPORT_KEEP_S:
            unlink_at(dfd, name)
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

    On a full disk the result its worker holds is moved here, which needs no room (`TaskClaims`).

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
    dfd = open_private_dir(state_dir / REPORTS_DIR, create=True)
    if dfd is None:
        return False
    stamp = time.time() if now is None else now
    target = task_id + JSON_SUFFIX
    temp = f".{task_id}.{secrets.token_hex(4)}.tmp"
    try:
        live = _prune_reports_at(dfd, stamp)
        if live >= REPORTS_MAX and target not in dir_names(dfd):
            return False
        payload = json.dumps(
            {"task_id": task_id, "secret": secret, "report": report, "created_at": stamp}
        ).encode()
        if len(payload) > REPORT_BODY_LIMIT:
            return False
        saved = False
        with contextlib.suppress(OSError):
            write_at(dfd, temp, payload)
            os.replace(temp, target, src_dir_fd=dfd, dst_dir_fd=dfd)
            saved = True
        if not saved:
            unlink_at(dfd, temp)
            saved = TaskClaims(state_dir).move_result(task_id, payload, dfd)
    except OSError:
        return False
    finally:
        os.close(dfd)
    return saved


def _delete_report(state_dir: Path, task_id: str) -> None:
    """Delete one persisted report file from `cloud-reports/` when present."""
    dfd = open_private_dir(state_dir / REPORTS_DIR, create=False)
    if dfd is None:
        return
    try:
        unlink_at(dfd, task_id + JSON_SUFFIX)
    finally:
        os.close(dfd)


def _keep_and_send(
    state_dir: Path,
    task_id: str,
    secret: str,
    report: dict[str, Any],
    sender: ReportSender | None,
    now: float | None,
) -> tuple[bool, int]:
    """Persist a report, then try to deliver it: whether it is safe, and the primary's answer."""
    stamp = time.time() if now is None else now
    saved = persist_report(state_dir, task_id, secret, report, stamp)
    deliver = sender or _UNIT_REPORT_SENDER or default_report_sender
    envelope = {"task_id": task_id, "secret": secret, "report": report, "created_at": stamp}
    status = deliver(state_dir, envelope)
    if saved and status in TERMINAL_STATUSES:
        _delete_report(state_dir, task_id)
    return saved or status in TERMINAL_STATUSES, status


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
    return _keep_and_send(state_dir, task_id, secret, report, sender, now)[1] == HTTP_OK


def failed_report(error: str) -> dict[str, Any]:
    """The report of a task that has no result."""
    return {"status": FAILED, "turns": [], "diff": "", "error": error}


def hand_over_report(
    state_dir: Path, task_id: str, secret: str, report: dict[str, Any]
) -> dict[str, Any] | None:
    """Hold a finished task's report until it is stored here or taken by the primary.

    Meanwhile it is on the disk beside the task's claim as well, for the timer's pass to go on with
    if this worker ends first.

    Args:
        state_dir: The gate's state folder.
        task_id: Checked task identifier.
        secret: The task's report secret.
        report: The report payload. The diff of one too large to be stored is kept as a file, and a
            failure that says where is reported.

    Returns:
        dict[str, Any] | None: The report that is safe; None when none was until the task's own time
            was over.
    """
    claims = TaskClaims(state_dir)
    claims.begin_result(task_id)
    stamp = time.time()
    fits = len(json.dumps(report).encode()) <= REPORT_BODY_LIMIT - JOB_DOC_LIMIT
    held = False
    end = time.monotonic() + HANDOVER_LIMIT_S
    while True:
        if not fits and KeptDiffs(state_dir).keep(task_id, str(report["diff"])):
            report, fits = failed_report(KeptDiffs.said(task_id, KEEP_DAYS)), True
        if fits:
            envelope = {"task_id": task_id, "secret": secret, "report": report, "created_at": stamp}
            held = held or claims.hold(task_id, envelope)
            if _keep_and_send(state_dir, task_id, secret, report, None, stamp)[0]:
                claims.forget_result(task_id)
                return report
        if time.monotonic() >= end:
            return None
        time.sleep(HANDOVER_RETRY_S)


def _is_there(path: Path) -> bool:
    """Whether a file is there.

    Raises:
        OSError: When that cannot be told now.
    """
    try:
        path.lstat()
    except (FileNotFoundError, NotADirectoryError):
        return False
    return True


def _take_job(state_dir: Path, task_id: str) -> None:
    """Take a job out of the spool: from here on the task never starts again.

    It may be gone from there: an earlier version took it out before the unit started.

    Its hour begins with this, unless the consumer has seen the unit before.

    Raises:
        OSError: When the task was ended first (`CloudTasks.end_job`), or the job stays there or may
            come back; the task must then not run.
    """
    spool = state_dir / SPOOL_DIR
    dfd = open_private_dir(spool, create=False)
    if dfd is None:
        if any(_is_there(spool / (task_id + suffix)) for suffix in (JSON_SUFFIX, ENDED)):
            raise PermissionError("the spool cannot be used")
        return
    try:
        if task_id + JSON_SUFFIX in dir_names(dfd):
            CloudTasks(str(state_dir)).note_start(dfd, task_id)
        try:
            os.unlink(task_id + JSON_SUFFIX, dir_fd=dfd)
        except FileNotFoundError:
            if task_id + ENDED in dir_names(dfd):
                raise
        os.fsync(dfd)
    finally:
        os.close(dfd)


def _start_word(task_id: str, secret: str, word: str, now: float) -> dict[str, Any]:
    """What a node sends its primary about a job's start: `STARTING` or `STARTED`."""
    return {"task_id": task_id, "secret": secret, "report": {"status": word}, "created_at": now}


def _task_has_ended(state_dir: Path, task_id: str, secret: str, waited: float) -> bool | None:
    """Whether the task of a job that its worker has just taken is over; None when nobody can say.

    The machine that keeps the task says so, by its own clock. For a node that is its primary, whose
    hour for the task begins with this question unless it has begun before. `waited` is how long the
    worker has been asking. A store that cannot be read now says nothing: the worker asks again.
    """
    gate = CloudTasks(str(state_dir))
    primary = _placement(state_dir)[0] == PRIMARY
    try:
        if primary or gate.job_task(task_id) is not None:
            return gate.hour_is_over(task_id)
    except (OSError, ValueError):
        return None
    tell = _UNIT_REPORT_SENDER or default_report_sender
    status = tell(state_dir, _start_word(task_id, secret, STARTED, time.time()))
    if status == HTTP_BAD and waited < EARLIER_HAND_OVER_S:
        return None  # it may still be waiting for this node to take the job
    if status in TASK_OPEN:
        return False
    return True if status in TASK_GONE else None


def _too_late(state_dir: Path, task_id: str, secret: str) -> bool:
    """Whether a worker must not run its task: that has ended, or nobody has said in time that not."""
    began = time.monotonic()
    end = began + START_ANSWER_LIMIT_S
    while (now := time.monotonic()) < end:
        ended = _task_has_ended(state_dir, task_id, secret, now - began)
        if (left := end - time.monotonic()) <= 0:
            break  # an answer that comes after the end counts no more
        if ended is not None:
            return ended
        time.sleep(min(START_ANSWER_RETRY_S, left))
    return True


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
    job.update({key: inputs[key] for key in OPTIONAL_JOB_KEYS if key in inputs})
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
    task_id = str(job["task_id"])
    secret = str(job["report_secret"])
    _take_job(state_dir, task_id)
    claims = TaskClaims(state_dir)
    if _UNIT_JOB_FACTORY is not None:
        runner = _UNIT_JOB_FACTORY(state_dir, jobs_root)
    else:
        claim = claims.one(task_id)
        runner = default_node_job(state_dir, jobs_root, "" if claim is None else claim.runtime)
    reported: dict[str, Any] | None = None

    def send(report: dict[str, Any]) -> bool:
        nonlocal reported
        reported = hand_over_report(state_dir, task_id, secret, report)
        return reported is not None

    if _too_late(state_dir, task_id, secret):
        send(failed_report(NO_WORKER))
    else:
        runner.run(job, send)
    # The folders only go once the runtime has confirmed that the container is gone (`Isolation`).
    if reported is not None and not (jobs_root / task_id).exists():
        claims.drop(task_id)
    # What the primary was told, which is not always what the task came to.
    status = FAILED if reported is None else str(reported["status"])
    return {"ok": status == COMPLETED, "status": status}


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
        self.claims = TaskClaims(self.state_dir)
        self.gate = CloudTasks(str(state_dir), clock=clock)
        self.primary_silent = False

    @contextlib.contextmanager
    def _locked(self) -> Any:  # noqa: ANN401
        """Serialize consumer ticks on this node when `fcntl` is available."""
        dfd = open_private_dir(self.state_dir / CONSUMER_DIR, create=True)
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
        try:
            doc = load_json_at(dfd, name, REPORT_BODY_LIMIT)
        except OSError:
            return False  # the next pass tries again
        if doc is None or not _envelope_ok(doc):
            unlink_at(dfd, name)
            return False
        status = self.sender(self.state_dir, doc)
        if status in TERMINAL_STATUSES:
            unlink_at(dfd, name)
        return status == HTTP_OK

    def flush_reports(self) -> int:
        """Retry every waiting report in `cloud-reports/`; return how many reached `200 OK`."""
        dfd = open_private_dir(self.state_dir / REPORTS_DIR, create=False)
        if dfd is None:
            return 0
        delivered = 0
        now = self.clock()
        try:
            _prune_reports_at(dfd, now)
            for name in dir_names(dfd):
                if name.endswith(JSON_SUFFIX) and self._flush_one_report(dfd, name):
                    delivered += 1
        finally:
            os.close(dfd)
        return delivered

    def _fail(self, task_id: str, secret: str, error: str) -> bool:
        """Report a task that will not run, or has died; True when the report is safe."""
        report = failed_report(error)
        return _keep_and_send(self.state_dir, task_id, secret, report, self.sender, self.clock())[0]

    def _report_waits(self, task_id: str) -> bool:
        """Whether the user cannot see yet how the task ended: its report is still on its way."""
        return self.claims.has_result(task_id) or self._result_waits(task_id)

    def _result_waits(self, task_id: str) -> bool:
        """Whether the worker's own report is on this machine, still to be taken."""
        stores = {self.state_dir, CloudTasks(str(self.state_dir)).store_dir()}
        return any(_is_there(store / REPORTS_DIR / (task_id + JSON_SUFFIX)) for store in stores)

    @staticmethod
    def _alive(claim: Claim) -> bool:
        """Whether a claim's unit still runs or may still start; a doubt counts as yes."""
        try:
            if AdminJobs.worker_running(claim.job_id):
                return True
            record = JobRecords.status(claim.job_id)
        except OSError:
            return True
        except ValueError:
            return False  # no job has such an id
        return record is not None and record.get("state") not in FINAL_STATES

    def _settle(self, claim: Claim) -> bool:
        """Bring a dead worker's task to its end; True when its checkout is not needed any more.

        A result the worker did come to is stored or delivered as it is, never replaced. One for a
        task the primary has ended already is refused there and dropped.

        Raises:
            OSError: When a file of the task cannot be read now; nothing was given up.
        """
        task_id, oldest = claim.task_id, self.clock() - REPORT_KEEP_S
        since = self.claims.kept_since(task_id)
        if since is not None:
            return since < oldest
        if self._result_waits(task_id):
            self.claims.forget_result(task_id)
            return True
        if not self.claims.has_result(task_id):
            if not self.claims.unfinished(task_id):
                return True  # stored or delivered before
            died = {
                "task_id": task_id,
                "secret": claim.secret,
                "report": failed_report(WORKER_DIED),
            }
            if not self.claims.hold(task_id, {**died, "created_at": self.clock()}):
                return False
        held = self.claims.held(task_id)
        if held is None or not _envelope_ok(held):
            self.claims.keep_checkout(task_id)
            if not self._fail(task_id, claim.secret, self._checkout_kept(task_id)):
                self.claims.keep_checkout(task_id, told=False)
            return False
        stamp = float(held["created_at"])
        if stamp < oldest:
            stamp = self.clock()  # the reports folder would drop it as an old one
        safe, _ = _keep_and_send(
            self.state_dir, task_id, claim.secret, held["report"], self.sender, stamp
        )
        if safe:
            self.claims.forget_result(task_id)
        return safe

    def _checkout_kept(self, task_id: str) -> str:
        """What is reported of a result that could not be written anywhere."""
        return (
            "The task finished, but its result could not be stored. Its checkout stays on the primary "
            f"for {KEEP_DAYS} days in the gate's state folder, as {self.jobs_root.name}/{task_id}."
        )

    def recover(self) -> int:
        """Clear up after every task whose unit has ended and left something; return how many.

        A claim stays, for the next pass, until the runtime has confirmed that the container is gone,
        nothing is left that only this machine has, and the folders are removed, in that order. A task
        that waits for its place has no claim and is not looked at.
        """
        cleared = 0
        self._finish_ended_jobs()
        folders = Isolation(str(self.jobs_root), lambda _name: False, lambda _name: None)
        for claim in self.claims.all():
            if self._alive(claim):
                continue
            try:
                if self._spooled(claim.task_id):
                    self._give_back(claim)
                    cleared += 1
                    continue
                # In this order: a job that is ended meanwhile is found in one of the two places.
                if self._spooled(claim.task_id, ENDED):
                    continue
            except OSError:
                continue  # the next pass tries again
            ended = clear_containers(claim.task_id, claim.runtime)
            try:
                settled = self._settle(claim)
            except OSError:
                settled = False
            if ended and settled and folders.clear(claim.task_id):
                self.claims.drop(claim.task_id)
                cleared += 1
        return cleared

    def _spooled(self, task_id: str, suffix: str = JSON_SUFFIX) -> bool:
        """Whether the task's job is in the spool, waiting or `ENDED`: no worker has begun it.

        Raises:
            OSError: When that cannot be told now.
        """
        return _is_there(self.state_dir / SPOOL_DIR / (task_id + suffix))

    def _finish_ended_jobs(self) -> None:
        """Go on with every task that was ended before its worker began, here or by the gate."""
        dfd = open_private_dir(self.state_dir / SPOOL_DIR, create=False)
        if dfd is None:
            return
        names: list[str] = []
        with contextlib.suppress(OSError):
            names = [name for name in dir_names(dfd) if name.endswith(ENDED)]
        for name in names:
            with contextlib.suppress(OSError):  # the next pass tries again
                self._end(dfd, name.removesuffix(ENDED))
        os.close(dfd)

    def _end(self, dfd: int, task_id: str) -> None:
        """End a task whose worker has not begun; one that has begun after all goes on.

        Every step may be the last one of this pass, and the next pass does it again.

        Raises:
            OSError: When it is not decided yet whether the worker begins.
        """
        if not self.gate.end_job(dfd, task_id):
            return
        told = stopped = False
        with contextlib.suppress(OSError):
            told = self._tell_ended(dfd, task_id)
        with contextlib.suppress(OSError, subprocess.SubprocessError):
            stopped = self._cannot_begin(task_id)
        if told and stopped:
            # A result is from a run whose job came back; `recover` settles it with the claim.
            if not self.claims.has_result(task_id):
                self.claims.drop(task_id)
            unlink_at(dfd, task_id + ENDED)

    def _tell_ended(self, dfd: int, task_id: str) -> bool:
        """Report a task that was ended before it began, unless that is known; True when it is safe.

        Raises:
            OSError: When it cannot be told now what is known of the task.
        """
        if self._report_waits(task_id):
            return True
        try:
            task = self.gate.job_task(task_id)
        except ValueError as error:
            raise OSError(str(error)) from error
        seen = self.gate.unit_seen(task_id)
        if not seen if task is None else task.get("status") not in (PENDING, RUNNING):
            return True  # the gate has ended it, or its primary has not let it start
        job = self._job(dfd, task_id, ENDED)
        reason = NO_WORKER if seen else NO_PLACE
        return job is None or self._fail(task_id, str(job["report_secret"]), reason)

    def _cannot_begin(self, task_id: str) -> bool:
        """Stop what was started for a task; True once no worker can begin it any more.

        A worker begins only with an open job record, and holds the job's lock until it ends. That the
        service manager took a stop says nothing yet.

        Raises:
            OSError: When that cannot be told now.
            SubprocessError: When the service manager does not answer.
        """
        claim = self.claims.one(task_id)
        records, unread = JobRecords.all()
        jobs = {str(record["id"]) for record in records if self._is_own(record, task_id)}
        if claim is not None:
            jobs.add(claim.job_id)
        ended = [self._ended_unit(job_id) for job_id in sorted(jobs)]
        known = claim is not None or not (unread or self.claims.has_claim(task_id))
        return known and all(ended)

    @staticmethod
    def _ended_unit(job_id: str) -> bool:
        """Stop a job's unit and close its record; True when its worker is gone and none comes."""
        if AdminJobs.unit_state(job_id) not in ENDED_UNIT_STATES:
            AdminJobs.systemctl(["stop", "--no-block", AdminJobs.unit_name(job_id)])
            if AdminJobs.unit_state(job_id) not in ENDED_UNIT_STATES:
                return False
        if JobRecords.read(job_id) is not None:
            AdminJobs.finish(job_id, STATE_FAILED, note=NO_WORKER)
            record = JobRecords.read(job_id)
            if record is not None and record.get("state") not in FINAL_STATES:
                return False
        return not AdminJobs.worker_running(job_id)

    def _give_back(self, claim: Claim) -> None:
        """Give up the claim of a job whose worker never began.

        The job waits again and has kept its place, unless its unit was asked for and failed: that
        ends the task here.

        Raises:
            OSError: When what became of the unit cannot be told now, or could not be reported.
        """
        record = JobRecords.read(claim.job_id)
        if record is not None and self._unit_failed(record):
            self._refuse(claim.task_id, claim.secret, NO_UNIT)
        self.claims.drop(claim.task_id)

    @staticmethod
    def _unit_failed(record: Mapping[str, Any]) -> bool:
        """Whether a job of which no worker took the task has failed once its unit was asked for.

        A failed record that says nothing more is none: its claim could not be written, and no unit
        was asked for. One that was cut off is none either, unless the service manager says that the
        unit failed: the consumer died before it asked, or the machine restarted.

        Raises:
            OSError: When the service manager does not answer now.
        """
        if record.get("state") == STATE_FAILED:
            return NOTE_FIELD in record or RESULT_FIELD in record
        if record.get("state") != STATE_INTERRUPTED:
            return False
        unit = AdminJobs.unit_state(str(record["id"]))
        if unit == UNIT_UNKNOWN:
            raise OSError("the service manager does not say what became of the job unit")
        return unit == UNIT_FAILED

    @staticmethod
    def _is_own(record: Mapping[str, Any], task_id: str) -> bool:
        """Whether a job was made for this task."""
        return (
            record.get("action") == AdminJobs.CLOUD_JOB_ACTION
            and isinstance(record.get("inputs"), dict)
            and record["inputs"].get("task_id") == task_id
        )

    @classmethod
    def _own_records(cls, task_id: str) -> list[dict[str, Any]]:
        """The records of the jobs that were made for this task."""
        return [record for record in AdminJobs.records() if cls._is_own(record, task_id)]

    def _refuse(self, task_id: str, secret: str, error: str) -> None:
        """End a job that no worker has begun, and none can: report why, then forget it.

        Raises:
            OSError: When a worker may still begin it, or the report is not safe; the job stays.
        """
        try:
            if not self._cannot_begin(task_id):
                raise OSError("a worker may still begin the task")
        except subprocess.SubprocessError as failure:
            raise OSError(str(failure)) from failure
        if not self._fail(task_id, secret, error):
            raise OSError("the report of a task that cannot start is not stored")
        dfd = open_private_dir(self.state_dir / SPOOL_DIR, create=False)
        if dfd is not None:
            unlink_at(dfd, task_id + JSON_SUFFIX)
            os.close(dfd)

    def _waiting_jobs(self, dfd: int) -> tuple[list[tuple[str, float | None]], set[str]]:
        """The task ids in the spool and when each came, the first first; and those not to start now.

        What is no job is removed, and so is a job whose task has ended, also for waiting too long.
        A job that cannot be read now stays, and is not started before it can be. One whose time cannot
        be read has none, and stands first.
        """
        found, unread = [], set()
        for name in dir_names(dfd):
            if not name.endswith(JSON_SUFFIX):
                continue
            task_id = name.removesuffix(JSON_SUFFIX)
            came = None
            try:
                came = os.stat(name, dir_fd=dfd, follow_symlinks=False).st_mtime_ns
                gone = self._given_up(task_id, came / NANOSECONDS) or self._never_began(task_id)
                if gone:
                    self._end(dfd, task_id)
                    continue
                if self._job(dfd, task_id) is None:
                    os.unlink(name, dir_fd=dfd)
                    continue
            except FileNotFoundError:
                continue  # its worker has taken it
            except OSError:
                unread.add(task_id)
            found.append((came, task_id))
        found.sort(key=lambda job: (job[0] or 0, job[1]))
        return [(task_id, came and came / NANOSECONDS) for came, task_id in found], unread

    def _given_up(self, task_id: str, came: float) -> bool:
        """Whether nobody waits for this job any more; a store that cannot be read keeps it.

        One whose report is on its way has ended, though the gate may not know yet: it was refused,
        and could not be taken out of the spool then.

        On a node the primary decides at the start (`_primary_lets_start`): it may have stopped the
        task's clock. What the primary never answers for goes when its report would.

        Raises:
            OSError: When it cannot be told now whether a report waits.
        """
        if self._report_waits(task_id):
            return True
        try:
            task = self.gate.job_task(task_id)
        except (OSError, ValueError):
            return False
        if task is None:
            limit = REPORT_KEEP_S if self._is_node() else WAIT_LIMIT_S
            return self.clock() - came >= limit
        return task.get("status") not in (PENDING, RUNNING)

    def _never_began(self, task_id: str) -> bool:
        """Whether a task's unit is up but has not taken its job within its hour.

        One whose unit is gone, as after a restart of the machine, waits again (`recover`). For a task
        that a primary keeps for this node, the primary says it (`_note_start`).
        """
        try:
            if self._asks_primary(task_id):
                return False
            over = self.gate.hour_is_over(task_id)
        except (OSError, ValueError):
            return False
        claim = self.claims.one(task_id) if over else None
        return claim is not None and AdminJobs.unit_state(claim.job_id) == UNIT_ACTIVE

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
        """Claim the start at the primary; without its yes the job stays and is asked for again.

        Raises:
            OSError: The job of a task that has ended there cannot be ended here now.
        """
        status = self._tell_primary(job["task_id"], job["report_secret"], STARTING)
        if status in TASK_GONE:
            self._end(dfd, job["task_id"])
        return status in TASK_OPEN

    def _tell_primary(self, task_id: str, secret: str, word: str) -> int:
        """Say where a job's start is; the primary's answer, 0 when it is away."""
        # One call per pass waits for a primary that is away: the queue's lock is held meanwhile.
        if self.primary_silent:
            return 0
        status = self.sender(self.state_dir, _start_word(task_id, secret, word, self.clock()))
        self.primary_silent = status == 0
        return status

    def _note_start(self, dfd: int, task_id: str) -> None:
        """A job's unit is up: its hour begins, at the machine that keeps its task.

        A primary that does not hear it leaves the task its whole day. It is told at each pass while
        the job waits for its worker, and its answer is the only word that the hour is over.
        """
        self.gate.note_start(dfd, task_id)
        with contextlib.suppress(OSError, ValueError):
            # The worker may have taken the job out of the spool already; the claim has the secret too.
            claim = self.claims.one(task_id) if self._asks_primary(task_id) else None
            if claim is not None:
                status = self._tell_primary(task_id, claim.secret, STARTED)
                if status in TASK_GONE:
                    self._end(dfd, task_id)

    def _take_back_claims(
        self, dfd: int, waiting: list[tuple[str, float | None]], live: LiveRuns
    ) -> None:
        """A job whose start was claimed but did not happen waits again, with its whole hour."""
        for task_id, came in waiting:
            if (
                self._start_noted(task_id)
                and not self.claims.has_claim(task_id)  # its worker may be about to note its hour
                and live.used(AgentRun(task_id, CLOUD, RUN_MEMORY, came or 0.0)) is None
                and not self._ran(task_id)
            ):
                self.gate.forget_start(dfd, task_id)

    def _start_noted(self, task_id: str) -> bool:
        """Whether a job's start is known to be claimed; one that cannot be read now is left alone."""
        with contextlib.suppress(OSError):
            return self.gate.start_noted(task_id)
        return False

    @staticmethod
    def _job(dfd: int, task_id: str, suffix: str = JSON_SUFFIX) -> dict[str, Any] | None:
        """The spooled job of a task, None when it is not well formed.

        Raises:
            OSError: When it is not there, or cannot be read now.
        """
        if not ID_RE.fullmatch(task_id):
            return None
        job = load_json_at(dfd, task_id + suffix, JOB_DOC_LIMIT)
        if not isinstance(job, dict) or not CloudTasks.job_ok(job) or job["task_id"] != task_id:
            return None
        return job

    def _launch(
        self, dfd: int, task_id: str, runner: tuple[str, str, str | None], live: LiveRuns
    ) -> bool:
        """Start one spooled job as an `AdminJobs` unit; False when it cannot start.

        The job stays in the spool until its worker takes it, so that neither a consumer that dies nor
        a restart of the machine before that loses anything. A job that is still there although it has
        already run, or its unit has failed, is not started again.

        Args:
            dfd: The open spool folder.
            task_id: The job's task.
            runner: This machine's id, the runtime its tasks run in now, and why none can start.
            live: This pass's look at the running runs.

        Raises:
            OSError: The job could not be read, or its claim or its refusal not be written down; it
                waits for the next tick.
        """
        job = None
        with contextlib.suppress(FileNotFoundError):
            job = self._job(dfd, task_id)
        if job is None or self._ran(task_id):
            unlink_at(dfd, task_id + JSON_SUFFIX)
            return False
        node_id, runtime, problem = runner
        secret = str(job["report_secret"])
        refusal = None if problem is None else f"This task was not started. {problem}"
        if any(self._unit_failed(record) for record in self._own_records(task_id)):
            refusal = NO_UNIT  # its claim was lost, or could not be read when `recover` looked
        if refusal is not None:
            self._refuse(task_id, secret, refusal)
            self.claims.drop(task_id)
            return False
        if not self._may_start(dfd, job):
            return False
        try:
            record = self._start_unit(job, node_id, runtime)
        except OSError as error:
            self.claims.drop(task_id)
            if not Storage.full_error(error):
                raise
            self._refuse(task_id, secret, DISK_FULL)
            return False
        if record.get("state") == STATE_FAILED:
            self._refuse(task_id, secret, NO_UNIT)
            self.claims.drop(task_id)
            return False
        live.launched(task_id, str(record["id"]))
        return True

    @classmethod
    def _ran(cls, task_id: str) -> bool:
        """Whether this task's own job has run to its end, and so has reported.

        One that was cut off has not, nor has one whose claim could not be written: its record has
        failed too, but without a result.
        """
        return any(
            record.get("state") in (STATE_DONE, STATE_FAILED) and RESULT_FIELD in record
            for record in cls._own_records(task_id)
        )

    def _start_unit(self, job: dict[str, Any], node_id: str, runtime: str) -> dict[str, Any]:
        """Write the job's record and its claim, then start its unit.

        Returns:
            dict[str, Any]: The record; it says `failed` when the unit could not start.

        Raises:
            OSError: When the record or the claim could not be written; nothing was started.
        """
        request = {
            "node": node_id,
            "action": AdminJobs.CLOUD_JOB_ACTION,
            "inputs": {
                **job,
                "state_dir": str(self.state_dir),
                "jobs_root": str(self.jobs_root),
            },
            "admin": SYSTEM_ADMIN,
            "secret_fields": ("report_secret", STARTING_DIFF, MODEL_TOKEN),
            "cancellable": False,
        }

        def claim(record: Mapping[str, Any]) -> None:
            secret = str(job["report_secret"])
            self.claims.write(Claim(job["task_id"], str(record["id"]), secret, runtime))

        return AdminJobs.start(request, self.admin_bin, before_unit=claim)

    def claim_spool(self) -> int:
        """Start the waiting jobs in `cloud-jobs/` that have a place now; return how many units are up.

        On a node only what its gate kept before nodes stopped taking tasks is there.
        """
        live = LiveRuns()
        queue = PrimaryRuns.queue(live)
        role, config = _placement(self.state_dir)
        if not CloudTasks(str(self.state_dir)).enabled() or role not in (PRIMARY, SECONDARY):
            return 0
        node_id = LOCAL_NODE if config is None else config.node_id
        dfd = open_private_dir(self.state_dir / SPOOL_DIR, create=False)
        if dfd is None:
            return 0
        try:
            return self._start_in_turn(dfd, node_id, (queue, live), contained=role == PRIMARY)
        finally:
            os.close(dfd)

    def _start_in_turn(
        self, dfd: int, node_id: str, runs: tuple[AgentRunQueue, LiveRuns], *, contained: bool
    ) -> int:
        """Queue every spooled job and start those that may start now.

        Args:
            dfd: The open spool folder.
            node_id: This machine's id.
            runs: The queue, and this pass's look at the running runs.
            contained: Whether this machine's tasks run in a container (Linux only).
        """
        waiting, unread = self._waiting_jobs(dfd)
        queue, live = runs
        self._leave_line(queue, live, {task_id for task_id, _ in waiting})
        if not waiting:
            return 0
        self.primary_silent = False
        self._take_back_claims(dfd, waiting, live)
        # Once for all of them, and before the queue's lock is held: the runtime may be slow to answer.
        asked = before_claim() if contained and sys.platform.startswith("linux") else ("", None)
        runner = (node_id, *asked)
        known = {run.run_id: run for run in queue.waiting()}
        held_back = self._out_of_order(queue, known, waiting)
        unsorted = [
            AgentRun(task_id, CLOUD, RUN_MEMORY, came)
            for task_id, came in waiting
            if came and task_id in known and not known[task_id].since and task_id not in held_back
        ]
        if unsorted:
            queue.sort(unsorted)
        for task_id, came in waiting:
            since = 0.0 if came is None or task_id in held_back else came
            run = AgentRun(task_id, CLOUD, RUN_MEMORY, since)
            # A claim that `recover` left without a run: what became of its unit is not known yet.
            if task_id in unread or (self.claims.has_claim(task_id) and live.used(run) is None):
                held_back.add(task_id)
            # One that is held back keeps its place. It is not asked for, so that it does not hold up
            # the others for longer than a starter that has gone.
            if task_id not in held_back or task_id not in known:
                queue.add(run)
        with contextlib.suppress(
            OSError
        ):  # The first job not written down waits for the next tick.
            queue.start(
                lambda run: self._launch(dfd, run.run_id, runner, live),
                mine=lambda run: run.kind == CLOUD and run.run_id not in held_back,
            )
        # Also the jobs that a consumer started before it died. Each stays in the spool for its worker.
        up = [task_id for task_id, _ in waiting if live.up(task_id)]
        for task_id in up:
            self._note_start(dfd, task_id)
        return len(up)

    @staticmethod
    def _out_of_order(
        queue: AgentRunQueue, known: Mapping[str, AgentRun], waiting: list[tuple[str, float | None]]
    ) -> set[str]:
        """The jobs whose order among themselves is not known now; none of them may start.

        They are the new ones while the time of one of them cannot be read. They stand in line without
        a time, and are put in order once it can be, or without it once it counts as given up.
        """
        new = {
            task_id for task_id, _ in waiting if task_id not in known or not known[task_id].since
        }
        untimed = new & {task_id for task_id, came in waiting if came is None}
        if any(task_id not in known or queue.asked_for(known[task_id]) for task_id in untimed):
            return new
        return set()

    @staticmethod
    def _leave_line(queue: AgentRunQueue, live: LiveRuns, spooled: set[str]) -> None:
        """Take out of the line each task whose worker has begun, or that has left the spool and ended.

        Nobody asks for it any more. Left there, it would hold up the runs of another kind until it
        counts as given up.
        """
        with contextlib.suppress(OSError):  # the next pass tries again
            if queue.waiting():
                queue.running()
            for run in queue.waiting():
                if run.kind == CLOUD and run.run_id not in spooled and live.used(run) is None:
                    queue.remove(run.run_id)

    def tick(self) -> dict[str, int]:
        """Run one pass: flush waiting reports, clear up after dead units, then claim spooled jobs.

        Returns:
            dict[str, int]: Counts of `"started"` units and `"delivered"` held reports.
        """
        with self._locked() as held:
            if not held:
                return {"started": 0, "delivered": 0}
            # First: a report that this pass delivers still waits here, and its diff's time starts now.
            store = CloudTasks(str(self.state_dir)).store_dir()
            for folder in {self.state_dir, store}:
                KeptDiffs(self.state_dir, store=folder).prune(
                    self.clock(), REPORT_KEEP_S, self._report_waits
                )
            delivered = self.flush_reports()
            self.recover()
            started = self.claim_spool()
            return {"started": started, "delivered": delivered}
