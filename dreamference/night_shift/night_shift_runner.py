"""`ragon-admin night run`.

works through the Night Shift queue inside a window (specs/DREAMFERENCE_RAGON_NIGHT_SHIFT.md
§5).

It never starts, stops or loads the model server, and gives way to anyone working interactively.
Admission (§5.2) decides whether the night runs at all; after that a scheduling loop starts tasks
while the window is open, the machine is quiet and memory admits one more, and stops them when
the window closes.

A paired node serving the same model is a second *lane* (specs/DREAMFERENCE_RAGON_NODE.md §12.3):
the tasks still run here, but some of them send their model requests to that node, each lane
holding as many tasks as its own KV pool allows. A task queued with `--on <node>` is not run here
at all: it is handed to that node, whose own runner works it (`NightShiftRemote`).
"""

import contextlib
import os
import re
import signal
import subprocess
import threading
import time
from collections.abc import Callable, Sequence
from datetime import date, datetime, timedelta
from pathlib import Path
from types import FrameType
from typing import TYPE_CHECKING, Any, ClassVar, Final

from dreamference.night_shift.background_quiet_hours import BackgroundQuietHours
from dreamference.night_shift.night_shift_autofill import NO_FINDINGS, NightShiftAutofill
from dreamference.night_shift.night_shift_automations import NightShiftAutomations
from dreamference.night_shift.night_shift_best_of_n import NightShiftBestOfN
from dreamference.night_shift.night_shift_compaction_audit import NightShiftCompactionAudit
from dreamference.night_shift.night_shift_host import GIB, NIGHT_POOL_SHARE, NightShiftHost
from dreamference.night_shift.night_shift_idle_window import NightShiftIdleWindow
from dreamference.night_shift.night_shift_index import NightShiftIndex
from dreamference.night_shift.night_shift_queue import RUNNABLE_STATUSES, NightShiftQueue
from dreamference.night_shift.night_shift_recurring import NightShiftRecurring
from dreamference.night_shift.night_shift_remote import NightShiftRemote
from dreamference.night_shift.night_shift_report import NightShiftReport
from dreamference.night_shift.night_shift_settings import NightShiftSettings

if TYPE_CHECKING:
    from dreamference.swe_bench.swe_bench_settings import SweBenchSettings

# Free memory a night run never eats into: room above earlyoom's 5% line (~6.2 GiB here).
MEMORY_RESERVE: Final[int] = 8 * GIB

POLL_S: Final[float] = 5.0
MARK_POLL_S: Final[float] = 0.01
OTHER_RUNS_UNREADABLE: Final[str] = "the machine's other agent runs cannot be read now"
# A code index refresh is skipped when less than this many seconds of its budget remain.
MIN_INDEX_BUDGET_S: Final[float] = 60.0


class NightShiftRunner:
    """One night run."""

    # Seams the tests replace: the clock's sleep, and the probes of the host.
    sleep = staticmethod(time.sleep)
    host = NightShiftHost
    index = NightShiftIndex
    remote = NightShiftRemote
    compaction_audit = NightShiftCompactionAudit
    ignore_sessions: bool = False
    # The compaction audit's lines for this run's report (compaction spec §10.3).
    compactions: ClassVar[list[str]] = []

    @classmethod
    def run(  # noqa: PLR0913
        cls,
        until: str | None = None,
        minutes: float | None = None,
        idle_minutes: float | None = None,
        night_dir: Path | None = None,
        ragon_bin: str | None = None,
        vllm_host: str | None = None,
        settings: NightShiftSettings | None = None,
        ignore_sessions: bool = False,
    ) -> int:
        """Runs the queue until the window closes or nothing is left.

        Args:
            until: `HH:MM` the window ends; defaults to the end of `[night] window`.
            minutes: Run for this many minutes instead of until a time of day.
            idle_minutes: How long the model server must have been idle before starting;
                defaults to `[night] idle_minutes` (10).
            night_dir: The queue directory; defaults to `$CODEX_HOME/night`.
            ragon_bin: The `ragon` executable; defaults to the installed branded build.
            vllm_host: The model server; defaults to the configured host.
            settings: Night Shift settings; defaults to the config file's.
            ignore_sessions: Do not wait for open `ragon` TUI sessions (for testing beside one;
                requests from them still block a start).

        Returns:
            int: 0 when the run completed (whatever its tasks did), 1 when it could not run.
        """
        startup_result = os.environ.pop("RAGON_NIGHT_STARTUP_RESULT", None)
        settings = settings or NightShiftSettings()
        night_dir = night_dir or NightShiftQueue.night_dir()
        auto_ctx = cls._start_automation_window(night_dir)
        if cls._quiet_hours_stop():
            cls._report_startup(
                startup_result, "Night Shift is paused during background quiet hours."
            )
            cls._settle_automation_window(auto_ctx, skipped_reason="background quiet hours")
            return 0
        started = datetime.now().astimezone()
        end = cls.window_end(started, until, minutes, settings.window)
        ragon_bin, vllm_host = cls._resolve_endpoints(ragon_bin, vllm_host)
        if not ragon_bin:
            message = "ragon is not built: run `ragon-admin codex build` first."
            cls._report_startup(startup_result, message)
            print(f"❌ {message}")  # noqa: T201 - CLI output
            return 1

        admission_refusal: str | None = None
        with NightShiftQueue.runner_lock(night_dir) as held:
            if not held:
                message = "Another night run holds the runner lock."
                cls._report_startup(startup_result, message)
                print(f"⚠️  {message}")  # noqa: T201 - CLI output
                cls._settle_automation_window(
                    auto_ctx, skipped_reason="another night run holds runner.lock"
                )
                return 1
            cls.compactions = cls.audit_compactions(night_dir, settings)
            # Repeating tasks due tonight become ordinary queued tasks first (night_shift_recurring.py);
            # what they did goes into the morning report's notes.
            # Autofill (night_shift_autofill.py) follows when `[night] autofill` is on: up to five
            # bounded tasks from QA findings, failing CI tests and open spec items; never fatal.
            # A node of a primary queues neither, and works off what it holds.
            repeating = cls._queue_new(night_dir, settings, ragon_bin)
            pending = cls.pending_tasks(night_dir)
            sent = cls.remote.sent_tasks(night_dir)
            if not pending and not sent:
                cls._report_startup(startup_result)
                print(  # noqa: T201 - CLI output
                    f"✅ Night Shift: nothing queued.{cls._audit_only_report(night_dir, started, repeating)}"
                )
                cls._settle_automation_window(auto_ctx, summary="Night Shift: nothing queued.")
                return 0
            print(f"🌙 Night Shift: {len(pending)} task(s) queued; window ends {end:%H:%M}.")  # noqa: T201 - CLI output
            notes: list[str] = list(repeating)
            # A task queued for another node is handed over whatever this machine's own state: that
            # node's runner admits it by that node's checks.
            sent += cls.remote.hand_off(night_dir, pending, notes)
            if sent:
                cls._report_startup(startup_result)
            local_tasks = [task for task in pending if not task.get("on")]
            looked_at = pending + [
                task for task in sent if task["id"] not in {t["id"] for t in pending}
            ]
            if local_tasks:
                idle = settings.idle_minutes if idle_minutes is None else idle_minutes
                cls.ignore_sessions = ignore_sessions
                admission_refusal = cls._run_local(
                    night_dir,
                    local_tasks,
                    settings,
                    ragon_bin,
                    vllm_host,
                    idle,
                    end,
                    notes,
                    None if sent else startup_result,
                )
            elif not sent:
                cls._report_startup(
                    startup_result, "No node admitted the queued Night Shift tasks."
                )
            cls.remote.collect(night_dir, sent, end, notes, wait=False)
        # Waiting for other nodes uses nothing of this machine's, so it does not hold the runner
        # lock: `server start`, `codex build` and `index` refuse while that is held.
        cls.remote.collect(night_dir, sent, end, notes, wait=True)
        final = cls._reread(night_dir, looked_at)
        path = cls._write_report(night_dir, started, final, notes)
        summary = cls._summary(final)
        cls._finish_automation_round(
            auto_ctx, final, admission_refusal if not sent else None, summary
        )
        print(  # noqa: T201 - CLI output
            f"✅ Night Shift finished: {summary}. "
            f"Report: {path or 'not written, see ' + str(night_dir / 'tasks')}"
        )
        return 0 if path else 1

    @classmethod
    def _run_local(  # noqa: PLR0913 - admission and scheduling share the runner's settings
        cls,
        night_dir: Path,
        local_tasks: list[dict[str, Any]],
        settings: NightShiftSettings,
        ragon_bin: str,
        vllm_host: str,
        idle: float,
        end: datetime,
        notes: list[str],
        startup_result: str | None,
    ) -> str | None:
        """Admits the local queue and reports the result before starting any tasks."""
        lane_notes: list[str] = []
        lanes, waiting, reason = cls._admit_lanes(
            vllm_host, ragon_bin, settings, idle, end, lane_notes
        )
        cls._report_startup(startup_result, reason)
        if reason:
            # The tasks on other nodes are still waited for by the caller.
            notes.append(f"Not run: {reason}. The tasks stay queued for the next night.")
            print(f"⚠️  {reason}")  # noqa: T201 - CLI output
            return reason

        local = lanes[0]
        notes.append(
            cls.budget_note(local["parallel"], local["budget"], local["kv_pool"], settings)
        )
        notes.extend(lane_notes)
        cls.refresh_indexes(local_tasks, settings, end, notes)
        cls.schedule(
            night_dir,
            local_tasks,
            settings,
            ragon_bin,
            vllm_host,
            end,
            local["parallel"],
            notes,
            context_budget=local["budget"],
            lanes=lanes,
            waiting=waiting,
        )
        return None

    @staticmethod
    def _report_startup(result_path: str | None, refusal: str | None = None) -> None:
        """Publishes Desktop's admission result even if the detached run continues."""
        if result_path is None:
            return
        path = Path(result_path)
        temporary = path.with_suffix(".tmp")
        # Desktop may close and remove its private result directory while the runner is waiting.
        with contextlib.suppress(OSError):
            with temporary.open("x", encoding="utf-8") as handle:
                handle.write(refusal or "accepted")
            temporary.replace(path)

    @classmethod
    def _queue_new(cls, night_dir: Path, settings: NightShiftSettings, ragon_bin: str) -> list[str]:
        """Queues tonight's repeating and autofilled tasks, except on a node; the report's notes."""
        nothing = cls.remote.nothing_new(night_dir, settings.autofill)
        if nothing is not None:
            return nothing
        today = date.today()
        repeating = NightShiftRecurring.queue_due(night_dir, ragon_bin, today)
        codex_home = NightShiftAutomations.codex_home(night_dir)
        if not os.environ.get("RAGON_AUTOMATION_RUN_ID") and (codex_home / "automations").is_dir():
            repeating.extend(cls._queue_automation_templates(codex_home, ragon_bin))
        return repeating + NightShiftAutofill.for_run(night_dir, settings, ragon_bin, today)

    @classmethod
    def _queue_automation_templates(cls, codex_home: Path, ragon_bin: str) -> list[str]:
        """Queues current templates through the same writer as the automation scheduler."""
        try:
            completed = subprocess.run(
                [ragon_bin, "night", "queue-due-templates"],
                env={**os.environ, "CODEX_HOME": str(codex_home)},
                check=True,
                capture_output=True,
                text=True,
            )
        except subprocess.CalledProcessError as error:
            return [f"Could not queue repeating tasks: {error.stderr.strip() or error}"]
        except OSError as error:
            return [f"Could not queue repeating tasks: {error}"]
        return completed.stdout.splitlines()

    @classmethod
    def _summary(cls, final: list[dict[str, Any]]) -> str:
        counts: dict[str, int] = {}
        for task in final:
            counts[task.get("status", "?")] = counts.get(task.get("status", "?"), 0) + 1
        return ", ".join(f"{count} {status}" for status, count in counts.items())

    @classmethod
    def _resolve_endpoints(
        cls, ragon_bin: str | None, vllm_host: str | None
    ) -> tuple[str | None, str]:
        if ragon_bin is None:
            from dreamference.runner.codex_installer import CodexInstaller

            ragon_bin = (
                os.environ.get("RAGON_NIGHT_RAGON_BIN") or CodexInstaller.get_codex_executable()
            )
        if vllm_host is None:
            from dreamference.config import DreamferenceConfig

            vllm_host = DreamferenceConfig().vllm_host
        return ragon_bin, vllm_host

    @classmethod
    def _start_automation_window(cls, night_dir: Path) -> tuple[Path, Path, str, int | None]:
        codex_home = NightShiftAutomations.codex_home(night_dir)
        auto_run_id = os.environ.get("RAGON_AUTOMATION_RUN_ID", "").strip()
        raw_sched = os.environ.get("RAGON_AUTOMATION_SCHEDULED_MS", "").strip()
        scheduled_ms = int(raw_sched) if raw_sched.lstrip("-").isdigit() else None
        if auto_run_id:
            NightShiftAutomations.mark_window_running(codex_home, auto_run_id)
        return codex_home, night_dir, auto_run_id, scheduled_ms

    @classmethod
    def _settle_automation_window(
        cls,
        auto_ctx: tuple[Path, Path, str, int | None],
        *,
        skipped_reason: str | None = None,
        summary: str | None = None,
    ) -> None:
        codex_home, _, auto_run_id, _ = auto_ctx
        if auto_run_id:
            NightShiftAutomations.finish_window_run(
                codex_home, auto_run_id, skipped_reason=skipped_reason, summary=summary
            )

    @classmethod
    def _finish_automation_round(
        cls,
        auto_ctx: tuple[Path, Path, str, int | None],
        final: list[dict[str, Any]],
        admission_refusal: str | None,
        summary: str,
    ) -> None:
        codex_home, night_dir, auto_run_id, scheduled_ms = auto_ctx
        NightShiftAutomations.record_worked_tasks(
            codex_home, night_dir, final, scheduled_at_ms=scheduled_ms
        )
        if not auto_run_id:
            return
        if admission_refusal:
            NightShiftAutomations.finish_window_run(
                codex_home, auto_run_id, skipped_reason=admission_refusal
            )
        else:
            NightShiftAutomations.finish_window_run(
                codex_home, auto_run_id, summary=f"Night Shift finished: {summary}."
            )

    @classmethod
    def _quiet_hours_stop(cls) -> bool:
        """Says so and returns True when background quiet hours forbid a Night Shift start now."""
        quiet = BackgroundQuietHours.refusal("night")
        if quiet:
            print(f"⚠️  {quiet}. The tasks stay queued.")  # noqa: T201 - CLI output
        return bool(quiet)

    @classmethod
    def _reread(cls, night_dir: Path, tasks: list[dict[str, Any]]) -> list[dict[str, Any]]:
        return [NightShiftQueue.read(night_dir, task["id"]) or task for task in tasks]

    @classmethod
    def lanes(
        cls, vllm_host: str, settings: NightShiftSettings
    ) -> tuple[list[dict[str, Any]], list[str]]:
        """This machine's model server and every paired node, each with its tasks and compaction limit.

        Args:
            vllm_host: This machine's model server.
            settings: Night Shift settings (`max_parallel`, `task_context`, `compact_at`, `nodes`).

        Returns:
            Tuple[List[Dict[str, Any]], List[str]]: The lanes, this machine's first; and the
            report's lines on the other lanes and on each paired node left out.
        """
        from dreamference.node.node_lanes import NodeLanes
        from dreamference.node.node_pairing import NodePairing

        def budget(pool):
            return cls.host.task_budget(
                settings.max_parallel, pool, settings.task_context, settings.compact_at
            )

        if NodeLanes.wanted(settings.nodes) == [] or not NodePairing.paired():
            kv_pool = (cls.host.metrics(vllm_host) or {}).get("kv_pool", 0.0)
            parallel, limit = budget(kv_pool)
            return [
                {
                    "name": "this machine",
                    "node": None,
                    "host": vllm_host,
                    "kv_pool": kv_pool,
                    "parallel": parallel,
                    "budget": limit,
                }
            ], []
        served = cls.host.served_model(vllm_host) or ("", 0)
        lanes, skipped = NodeLanes.lanes(vllm_host, served, settings.nodes, cls.host, budget)
        return lanes, [NodeLanes.describe(lane) for lane in lanes[1:]] + skipped

    @classmethod
    def _admit_lanes(
        cls,
        local_host: str,
        ragon_bin: str,
        settings: NightShiftSettings,
        idle: float,
        end: datetime,
        notes: list[str],
    ) -> tuple[list[dict[str, Any]], dict[str, NightShiftIdleWindow], str | None]:
        reason = cls.host_refusal(local_host)
        if reason:
            return [], {}, reason
        lanes, _ = cls.lanes(local_host, settings)
        waiting = {lane["host"]: NightShiftIdleWindow(idle * 60) for lane in lanes}
        initial_hosts = set(waiting)
        reason = cls.wait_for_idle(local_host, ragon_bin, idle, end, waiting)
        reason = reason or BackgroundQuietHours.refusal("night")
        if reason:
            return [], {}, reason

        lanes, lane_notes = cls.lanes(local_host, settings)
        # Keep each observed idle interval. A newly discovered server must earn its own.
        waiting = {
            lane["host"]: waiting.get(lane["host"], NightShiftIdleWindow(idle * 60))
            for lane in lanes
            if lane["host"] in waiting or lane["host"] not in initial_hosts
        }
        notes.extend(lane_notes)
        return lanes, waiting, None

    @classmethod
    def admit(
        cls,
        vllm_host: str,
        ragon_bin: str,
        idle_minutes: float,
        end: datetime,
        replicas: Sequence[str] = (),
    ) -> str | None:
        """The admission checks of §5.2, in order.

        The first failure is the reason the night does not run.

        With `replicas` (other model servers the run may use) the run starts once any of the
        servers has been idle: an open session here then holds back this machine's lane only.

        Returns:
            Optional[str]: The reason, or None when the run may start.
        """
        waiting = (
            {host: NightShiftIdleWindow(idle_minutes * 60) for host in [vllm_host, *replicas]}
            if replicas
            else None
        )
        return cls.host_refusal(vllm_host) or cls.wait_for_idle(
            vllm_host, ragon_bin, idle_minutes, end, waiting
        )

    @classmethod
    def host_refusal(cls, vllm_host: str) -> str | None:
        """Check the primary model and machine-wide admission constraints."""
        if cls.host.served_model(vllm_host) is None:
            return (
                f"the model server at {vllm_host} is not answering (the night run never starts it)"
            )
        if not cls.host.host_safety_ok():
            return "the host-safety checks failed (see `ragon-admin server start` for the details)"
        available = cls.host.mem_available_bytes()
        if available < MEMORY_RESERVE:
            return f"only {available / GIB:.1f} GiB of memory is available; a night run needs {MEMORY_RESERVE // GIB}"
        heavy = cls.host.heavy_jobs()
        if heavy:
            return "; ".join(heavy)
        return None

    @classmethod
    def wait_for_idle(
        cls,
        vllm_host: str,
        ragon_bin: str,
        idle_minutes: float,
        end: datetime,
        waiting: dict[str, NightShiftIdleWindow] | None = None,
    ) -> str | None:
        """Waits until nobody has used the model for `idle_minutes`.

        no TUI session, no running or queued request, and the server's prompt-token counter
        unchanged throughout.

        Returns:
            Optional[str]: Why the run cannot start (someone is working, or the window ran out
            while waiting); None once the model has been idle long enough.
        """
        if waiting is None:
            waiting = {vllm_host: NightShiftIdleWindow(idle_minutes * 60)}
        while True:
            retries = []
            refusal = None
            for host in list(waiting):
                result = cls._poll_idle(waiting, host, vllm_host, ragon_bin)
                if result is None:
                    return None
                if isinstance(result, str):
                    refusal = refusal or result
                else:
                    retries.append(result)
            if not retries:
                return refusal
            if datetime.now().astimezone() >= end:
                return f"the model was in use until the window closed ({idle_minutes:g} idle minutes needed)"
            cls.sleep(min(retries))

    @classmethod
    def _poll_idle(
        cls, waiting: dict[str, NightShiftIdleWindow], host: str, local_host: str, ragon_bin: str
    ) -> str | float | None:
        window = waiting.get(host)
        if window is None:
            return None
        if (
            host == local_host
            and not cls.ignore_sessions
            and cls.host.interactive_ragon_pids(ragon_bin)
        ):
            window.quiet_since = None
            return "a Ragon session is open (interactive use wins)"
        if host == local_host:
            result = window.observe(cls.host.metrics(host))
        else:
            result = window.observe_status(cls.host.node_status(host))
        if result is None:
            del waiting[host]
        return result

    @classmethod
    def refresh_indexes(
        cls,
        pending: list[dict[str, Any]],
        settings: NightShiftSettings,
        end: datetime,
        notes: list[str],
    ) -> None:
        """Refreshes the code index of every repository with queued tasks, one at a time, before any task starts.

        So each begins with a fresh index (code-index spec §6.3). `ragon-code` admits
        and sandboxes its own runs; a refresh that does not finish leaves the index as it was,
        which the router's answers already account for.

        Args:
            pending: The night's tasks.
            settings: Night Shift settings (`index`, `index_timeout`).
            end: When the window closes.
            notes: The morning report's notes, appended to.
        """
        if not settings.index:
            return
        binary = cls.index.executable()
        if binary is None:
            return
        repos: list[str] = []
        for task in pending:
            if task.get("remote"):
                # Another machine's repository, held here as a bare job repository: not indexed.
                continue
            if task.get("repo") and task["repo"] not in repos:
                repos.append(task["repo"])
        for repo in repos:
            if quiet := BackgroundQuietHours.refusal("index"):
                notes.append(f"Code indexes not refreshed: {quiet}.")
                return
            # Never more than half of what is left of the window: the tasks are what it is for.
            budget = min(settings.index_timeout_s, (end.timestamp() - time.time()) / 2)
            if budget < MIN_INDEX_BUDGET_S:
                notes.append(f"Code index of {repo}: not refreshed, the window is nearly over.")
                continue
            if not Path(repo).is_dir():
                continue
            notes.append(f"Code index of {repo}: {cls.index.refresh(binary, Path(repo), budget)}.")

    @classmethod
    def budget_note(
        cls, parallel: int, budget: int | None, kv_pool: float, settings: NightShiftSettings
    ) -> str:
        """The report's line on how the KV pool was divided.

        Args:
            parallel: Tasks at once.
            budget: Each task's compaction limit, or None.
            kv_pool: Tokens of KV cache, 0 if unknown.
            settings: Night Shift settings.

        Returns:
            str: The note.
        """
        head = f"Up to {parallel} task(s) at once (max_parallel {settings.max_parallel}"
        if not kv_pool:
            tail = f"; the KV pool is unknown, so one at a time{f', compacting at {budget} tokens' if budget else ''})."
        elif budget is None:
            tail = (
                f", KV pool {int(kv_pool)} tokens). compact_at = 0: no per-task limit is passed, so "
                f"the tasks together are not held to the pool."
            )
        else:
            source = (
                "compact_at"
                if settings.compact_at
                else f"{int(NIGHT_POOL_SHARE * 100)}% of the pool, split {parallel} way(s)"
            )
            tail = f", KV pool {int(kv_pool)} tokens); each task's session compacts at {budget} tokens ({source})."
        return head + tail

    @classmethod
    def schedule(  # noqa: PLR0913
        cls,
        night_dir: Path,
        pending: list[dict[str, Any]],
        settings: NightShiftSettings,
        ragon_bin: str,
        vllm_host: str,
        end: datetime,
        parallel: int,
        notes: list[str],
        context_budget: int | None = None,
        lanes: list[dict[str, Any]] | None = None,
        waiting: dict[str, NightShiftIdleWindow] | None = None,
    ) -> None:
        """Starts tasks while the window is open, the machine is quiet and memory admits one more.

        At the window's end asks every running task to stop (it is then `interrupted`). Each task
        compacts at `context_budget`, its share of the KV pool (None: no limit is passed).

        With `lanes`, a task goes to the first lane that has room and nothing in its way: this
        machine's server first, then each replica, each holding its own `parallel` tasks and
        compacting them at its own `budget`.
        """
        lanes = lanes or [
            {
                "name": "this machine",
                "node": None,
                "host": vllm_host,
                "parallel": parallel,
                "budget": context_budget,
            }
        ]
        queue = cls.round_robin(pending)
        active: list[tuple] = []
        end_ts = end.timestamp()
        paused_for: str | None = None
        lane_waits: dict[str, str] = {}
        stopping = False

        def request_stop(_signum: int, _frame: FrameType | None) -> None:
            nonlocal stopping
            stopping = True

        with contextlib.ExitStack() as stack:
            cls._register_stop_signals(stack, request_stop)
            stack.callback(cls._stop_active, active)
            while (queue or active) and not stopping:
                active[:] = [(thread, run) for thread, run in active if thread.is_alive()]
                if time.time() >= end_ts:
                    notes.extend(
                        [
                            f"The window closed with {len(queue)} task(s) not started; they stay queued."
                        ]
                        if queue
                        else []
                    )
                    return
                free = [
                    lane
                    for lane in lanes
                    if sum(1 for _, run in active if cls.lane_of(run, vllm_host) == lane["host"])
                    < lane["parallel"]
                    and cls._lane_ready(
                        lane, waiting, vllm_host, ragon_bin, notes if queue else None, lane_waits
                    )
                ]
                if not queue or not free:
                    cls.sleep(POLL_S)
                    continue
                started, reason, quiet = cls._start_next(
                    night_dir, queue, free, active, settings, ragon_bin, end_ts
                )
                if quiet:
                    notes.append(f"Not run: {quiet}. Queued tasks stay for the next night.")
                    queue.clear()
                    continue
                if started or reason is None:
                    # Close an expired window on the next pass.
                    paused_for = None
                    continue
                # The free-memory figure changes on every poll; report only when the reason changes.
                kind = cls.reason_kind(reason)
                if kind != paused_for:
                    notes.append(
                        f"{datetime.now():%H:%M}: waiting to start the next task: {reason}."
                    )
                    paused_for = kind
                cls.sleep(POLL_S)

    @staticmethod
    def _register_stop_signals(
        stack: contextlib.ExitStack, stop: Callable[[int, FrameType | None], None]
    ) -> None:
        if threading.current_thread() is threading.main_thread():
            for signum in (signal.SIGINT, signal.SIGTERM):
                previous = signal.signal(signum, stop)
                stack.callback(signal.signal, signum, previous)

    @staticmethod
    def _stop_active(active: list[tuple]) -> None:
        for _, run in active:
            run.stop_event.set()
        for thread, _ in active:
            thread.join()

    @classmethod
    def _lane_ready(
        cls,
        lane: dict[str, Any],
        waiting: dict[str, NightShiftIdleWindow] | None,
        local_host: str,
        ragon_bin: str,
        notes: list[str] | None,
        lane_waits: dict[str, str],
    ) -> bool:
        if not waiting:
            return True
        host = lane["host"]
        idle_wait = cls._poll_idle(waiting, host, local_host, ragon_bin)
        if idle_wait is None:
            return True
        reason = idle_wait if isinstance(idle_wait, str) else "its model idle interval"
        if notes is not None and lane_waits.get(host) != reason:
            notes.append(f"{lane['name']}: waiting to start the next task: {reason}.")
            lane_waits[host] = reason
        return False

    @classmethod
    def _start_next(  # noqa: PLR0913
        cls,
        night_dir: Path,
        queue: list[dict[str, Any]],
        free: list[dict[str, Any]],
        active: list[tuple],
        settings: NightShiftSettings,
        ragon_bin: str,
        end_ts: float,
    ) -> tuple[bool, str | None, str | None]:
        """Starts the first task on a free lane, or says what holds it back.

        The check, the start and the mark in the queue are one step for the cloud tasks and
        automations, which count this run's tasks before they start.

        Returns:
            tuple[bool, str | None, str | None]: Whether a task started, else the blocker's reason
            or the quiet hours'. All three are false or absent when the window closes.
        """
        with contextlib.ExitStack() as stack:
            try:
                stack.enter_context(cls.host.agent_runs_still())
            except OSError:
                return False, OTHER_RUNS_UNREADABLE, None
            lane, reason = cls._pick_lane(free, ragon_bin, active, settings)
            if lane is None:
                return False, reason, None
            quiet = BackgroundQuietHours.refusal("night")
            if time.time() >= end_ts:
                return False, None, None
            if quiet:
                return False, None, quiet
            task = queue.pop(0)
            thread, run = cls._start_task(night_dir, task, lane, settings, ragon_bin, end_ts)
            active.append((thread, run))
            cls._until_marked(night_dir, task["id"], thread)
            return True, None, None

    @classmethod
    def _start_task(
        cls,
        night_dir: Path,
        task: dict[str, Any],
        lane: dict[str, Any],
        settings: NightShiftSettings,
        ragon_bin: str,
        end_ts: float,
    ) -> tuple[threading.Thread, Any]:
        """Starts one task on a lane and returns its thread and run."""
        deadline = min(end_ts, time.time() + settings.task_timeout_s)
        # One attempt, or best-of-N (`[night] best_of`): the same slot either way.
        run = NightShiftBestOfN.task_run(
            night_dir,
            task,
            settings,
            ragon_bin,
            deadline,
            model_host=lane["host"],
            context_budget=lane["budget"],
            model_node=lane["name"] if lane.get("node") else None,
            window_end=end_ts,
        )
        run.lane_host = lane["host"]
        thread = threading.Thread(target=run.run, name=f"night-{task['id']}", daemon=True)
        thread.start()
        return thread, run

    @staticmethod
    def _until_marked(night_dir: Path, task_id: str, thread: threading.Thread) -> None:
        """Waits until the started task says in the queue that it runs, or is over.

        It marks itself first of all, or ends. A record that cannot be read now says neither: until
        the mark is seen, no other agent run may take the task's place.
        """
        while thread.is_alive():
            record = NightShiftQueue.read(night_dir, task_id)
            if record is None:
                if NightShiftQueue.is_gone(night_dir, task_id):
                    return
            elif record.get("status") not in RUNNABLE_STATUSES:
                return
            thread.join(MARK_POLL_S)

    @classmethod
    def _pick_lane(
        cls,
        free: list[dict[str, Any]],
        ragon_bin: str,
        active: list[tuple],
        settings: NightShiftSettings,
    ) -> tuple[dict[str, Any] | None, str | None]:
        """The first lane with nothing in its way, or the first blocker's reason.

        Args:
            free: The lanes with room for one more task.
            ragon_bin: The `ragon` executable.
            active: The running tasks.
            settings: Night Shift settings.

        Returns:
            Tuple[Optional[Dict[str, Any]], Optional[str]]: The chosen lane and None, or
            None and the first lane's blocker reason.
        """
        reason: str | None = None
        for candidate in free:
            # This machine's lane is asked exactly as before lanes existed; a replica's
            # says it is not this machine's, so a session open here does not hold it up.
            blocked = (
                cls.start_blocker(candidate["host"], ragon_bin, active, settings)
                if candidate.get("node") is None
                else cls.start_blocker(candidate["host"], ragon_bin, active, settings, local=False)
            )
            if blocked is None:
                return candidate, None
            reason = reason or (
                blocked if candidate.get("node") is None else f"{candidate['name']}: {blocked}"
            )
        return None, reason

    @classmethod
    def reason_kind(cls, reason: str) -> str:
        """A start blocker's reason with its figures removed, so one wait is noted once.

        Args:
            reason: What `start_blocker` returned.

        Returns:
            str: The reason with every number replaced by `#`.
        """
        return re.sub(r"\d+(?:\.\d+)?", "#", reason)

    @classmethod
    def lane_of(cls, run: object, default: str) -> str:
        """Args: run: A running task (or benchmark instance). default: The run's own model server.

        Returns:
            str: The model server the task sends its requests to.
        """
        return getattr(run, "lane_host", None) or default

    @classmethod
    def lane_load(cls, host: str, *, local: bool) -> tuple[float | None, str]:
        """Read the combined running and queued load from the local or peer probe."""
        if local:
            metrics = cls.host.metrics(host)
            return (
                metrics["running"] if metrics is not None else None,
                "the model server's /metrics does not answer",
            )
        status = cls.host.node_status(host) or {}
        running, queued = status.get("running_requests"), status.get("queued_requests")
        load = running + queued if running is not None and queued is not None else None
        return load, "the model server's load status is unavailable"

    @classmethod
    def start_blocker(
        cls,
        vllm_host: str,
        ragon_bin: str,
        active: list[tuple],
        settings: "NightShiftSettings | SweBenchSettings",
        local: bool = True,
        priority: bool = False,
    ) -> str | None:
        """Whether another task may start now (§5.5 and memory).

        An outside request is one beyond the night's own: the engine's running and queued
        requests exceed the number of night tasks currently waiting on the model.

        Args:
            vllm_host: The model server the task would use.
            ragon_bin: The `ragon` executable.
            active: The running tasks.
            settings: Night Shift's or a SWE-bench run's settings; only `task_memory` is read.
            local: Whether that server is this machine's. An open `ragon` session here uses this
                machine's server, so it blocks this machine's lane and no other; a replica's own
                users show up as its outside requests.
            priority: The model gate in front of that server refuses everyone but this run
                (a SWE-bench run's hold, specs/DREAMFERENCE_RAGON_SWE_BENCH.md §18): open
                sessions and other requests no longer hold a start back; memory still does.

        Returns:
            Optional[str]: What blocks a start, or None.
        """
        if (
            local
            and not priority
            and not cls.ignore_sessions
            and cls.host.interactive_ragon_pids(ragon_bin)
        ):
            return "a Ragon session is open"
        load, missing = cls.lane_load(vllm_host, local=local)
        if load is None:
            return missing
        ours = sum(
            1 for _, run in active if run.in_model and cls.lane_of(run, vllm_host) == vllm_host
        )
        if not priority and load > ours:
            return "the model server is serving a request that is not the night run's"
        cap = cls.host.parse_size(settings.task_memory)
        headroom = 0
        for _, run in active:
            unit = run.current_unit
            used = cls.host.scope_memory_current(f"{unit}.scope") if unit else 0
            headroom += max(0, cap - used)
        try:
            places = cls.host.agent_run_places()
        except OSError:
            return OTHER_RUNS_UNREADABLE
        headroom += sum(max(0, limit - used) for limit, used in places)
        available = cls.host.mem_available_bytes() - headroom
        if available < MEMORY_RESERVE + cap:
            return (
                f"{available / GIB:.1f} GiB is free after the running tasks' allowance; "
                f"one more needs {(MEMORY_RESERVE + cap) / GIB:.0f}"
            )
        return None

    @classmethod
    def pending_tasks(cls, night_dir: Path) -> list[dict[str, Any]]:
        """Returns queued and interrupted tasks of every repository, oldest first.

        List[Dict[str, Any]]: Queued and interrupted tasks of every repository, oldest first.
        """
        waiting = [
            task
            for task in NightShiftQueue.tasks(night_dir)
            if task.get("status") in RUNNABLE_STATUSES
        ]
        # A rank set on the Admin page puts a task ahead of the unranked; the sort is stable.
        return sorted(
            waiting, key=lambda task: (not isinstance(task.get("rank"), int), task.get("rank") or 0)
        )

    @classmethod
    def round_robin(cls, tasks: list[dict[str, Any]]) -> list[dict[str, Any]]:
        """Orders tasks first in, first out within a repository and alternates between repositories.

        So one long list cannot starve another (§4).

        Args:
            tasks: Tasks, oldest first.

        Returns:
            List[Dict[str, Any]]: The order to start them in.
        """
        if any(isinstance(task.get("rank"), int) for task in tasks):
            # An order set on the Admin page is the run order, across repositories too.
            return list(tasks)
        by_repo: dict[str, list[dict[str, Any]]] = {}
        for task in tasks:
            by_repo.setdefault(task.get("repo", ""), []).append(task)
        order: list[dict[str, Any]] = []
        lists = list(by_repo.values())
        while any(lists):
            for repo_tasks in lists:
                if repo_tasks:
                    order.append(repo_tasks.pop(0))
        return order

    @classmethod
    def window_end(
        cls, now: datetime, until: str | None, minutes: float | None, window: str
    ) -> datetime:
        """When this run must stop.

        Args:
            now: The start time, timezone-aware.
            until: `HH:MM`, or None for the window's end.
            minutes: A duration instead, if given.
            window: The configured `HH:MM-HH:MM` window.

        Returns:
            datetime: The next such time after `now`.
        """
        if minutes is not None:
            return now + timedelta(minutes=minutes)
        if until:
            hour, minute = (int(part) for part in until.split(":"))
        else:
            _, end = NightShiftSettings.parse_window(window)
            hour, minute = end.hour, end.minute
        return NightShiftSettings.next_local_time(now, hour, minute)

    @classmethod
    def audit_compactions(cls, night_dir: Path, settings: NightShiftSettings) -> list[str]:
        """Audits the compactions of the sessions written since the last run (compaction spec §10.3).

        Args:
            night_dir: The queue directory, where the audit keeps its state.
            settings: Night Shift settings (`compaction_audit`).

        Returns:
            list[str]: The report's lines; empty when switched off or nothing compacted.
        """
        if not settings.compaction_audit:
            return []
        sessions = Path(os.environ.get("CODEX_HOME") or Path.home() / ".ragon") / "sessions"
        try:
            return cls.compaction_audit.run(sessions, night_dir)
        except Exception as error:  # noqa: BLE001 - a report section must never stop a night run
            return [f"The audit could not run: {error}."]

    @classmethod
    def _audit_only_report(cls, night_dir: Path, started: datetime, notes: list[str]) -> str:
        """Writes a taskless report, when the compaction audit or the night's notes have something to say.

        Args:
            night_dir: Night Shift's folder.
            started: When the run started.
            notes: What repeating tasks and autofill said; a repeating task not queued is one.

        Returns:
            str: Where it went, as a sentence for the console line; "" when nothing was written.
        """
        notes = [note for note in notes if note != NO_FINDINGS]
        if not cls.compactions and not notes:
            return ""
        return f" Report: {cls._write_report(night_dir, started, [], notes)}"

    @classmethod
    def _write_report(
        cls, night_dir: Path, started: datetime, tasks: list[dict[str, Any]], notes: list[str]
    ) -> Path | None:
        """Writes the morning report; None when the disk refuses it (the tasks stay in the queue)."""
        text = NightShiftReport.render(started, tasks, notes, compactions=cls.compactions)
        try:
            return NightShiftReport.write(night_dir, started, text)
        except OSError as error:
            notes.append(f"The report could not be written: {error}")
            return None
