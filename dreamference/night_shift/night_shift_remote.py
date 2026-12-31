"""Night tasks handed to the primary (specs/DREAMFERENCE_RAGON_NODE.md §13.3, §13.5, §13.7).

Nodes only compute the model: a paired node takes no task from here, and the primary keeps its own.
What a node already holds it finishes, and its result is still fetched.

`/night add --on <primary>` records the primary with the task. At night this machine's runner does
not run it: it pushes the task's base commit to that machine's job repository over the pairing and
asks it to queue the task in its own Night Shift queue. Its own runner then works it with
its own `ragon exec` against its own model server over loopback, inside a sandbox that hides the
node owner's home folder and gives the task a `CODEX_HOME` of its own. When the node has finished
it, the branch `night/<id>` is fetched back here and the morning report lists the task with the
node it ran on.

On this machine a handed-over task is `sent` until its result comes back; a `/night drop` of it is
forwarded to the node. Nothing is merged: the branch arrives as a branch.
"""

import base64
import json
import os
import socket
import subprocess
import sys
import time
from datetime import date, datetime, timedelta
from pathlib import Path
from typing import Any, Final

from dreamference.night_shift.night_shift_queue import FINAL_STATUSES, NightShiftQueue
from dreamference.night_shift.night_shift_recurring import NightShiftRecurring
from dreamference.node.node_settings import ROLE_PRIMARY, ROLE_SECONDARY, NodeSettings
from dreamference.runner.safe_git import SafeGit

# How often a waiting run asks the nodes about the tasks it sent.
POLL_S: Final[float] = 120.0

# What git says when the other side takes no history from a shallow clone.
SHALLOW_REFUSED: Final[str] = "shallow update not allowed"

# The most a task's text may be, as sent to a node.
MAX_TASK_CHARS: Final[int] = 20_000

# How long a node keeps a finished task from another machine: a day after the sender fetched it,
# 14 days when nobody did (the jobs' rule, §13.7).
KEEP_AFTER_FETCH: Final[timedelta] = timedelta(days=1)
KEEP_UNFETCHED: Final[timedelta] = timedelta(days=14)

# Statuses on this machine of a task that another node holds.
CANCEL_REQUESTED: Final[str] = "cancel-requested"
SENT: Final[str] = "sent"
SENT_STATUSES: Final[tuple] = (SENT, CANCEL_REQUESTED)
SSH_FAILED: Final[int] = 255
QUEUED: Final[str] = "queued"
OP_SUBMIT: Final[str] = "night-submit"
OP_STATUS: Final[str] = "night-status"
OP_CANCEL: Final[str] = "night-cancel"
NODE_REFUSED: Final[str] = (
    "a Night Shift task cannot run on a node: nodes only compute the model, and every task runs on "
    "the primary; queue it on the primary, {primary}"
)
NOTHING_NEW: Final[str] = (
    "Repeating tasks and autofill queue nothing on this node: nodes only compute the model. Create "
    "them on the primary, {primary}."
)
NO_SUCH_TASK: Final[str] = "no such task from another node"

# `night-submit -`: the request comes on standard input. One argument of a Linux command holds at
# most 131072 bytes (MAX_ARG_STRLEN), and the sender's own `ssh` could not start with a longer request
# (it failed as "did not answer", and the task stayed queued). json.dumps writes each non-ASCII
# character as six, so a 20,000-character task in Cyrillic or CJK makes a 160,000-character request.
# A request longer than ARGUMENT_LIMIT goes on standard input; a node reads at most MAX_REQUEST_CHARS
# there. ARGUMENT_LIMIT is deliberately far below the limit: only one Windows sshd was measured (it
# carried 129,693 characters), and a short request keeps the argument every node reads.
STDIN_ARGUMENT: Final[str] = "-"
ARGUMENT_LIMIT: Final[int] = 30_000
MAX_REQUEST_CHARS: Final[int] = 1_000_000
# The word in an older node's refusal of `night-submit -`: it decoded the `-` as the request.
OLD_NODE_WORD: Final[str] = "base64"
RUNNING: Final[str] = "running"

# The newline a printed line ends with: `print`'s default.
LINE_END: Final[str] = "\n"


def _say(text: str, error: bool = False) -> None:
    """Write one line of the node's answer to stdout, or one of the refusal's to stderr.

    Args:
        text: The line, without its newline.
        error: Write to stderr, the refusal's channel, rather than stdout.
    """
    (sys.stderr if error else sys.stdout).write(f"{text}{LINE_END}")


class NightShiftRemote:
    """Both halves: the sender's hand-off and collection, and the node's `night-*` operations."""

    # Seam: the tests replace the clock's sleep.
    sleep = staticmethod(time.sleep)

    # -- the sender ------------------------------------------------------------------------------

    @classmethod
    def sent_tasks(cls, night_dir: Path) -> list[dict[str, Any]]:
        """Args: night_dir: The queue directory.

        Returns:
            List[Dict[str, Any]]: Tasks handed to another node whose result has not come back.
        """
        return [
            task
            for task in NightShiftQueue.tasks(night_dir)
            if task.get("on") and task.get("status") in SENT_STATUSES
        ]

    @classmethod
    def hand_off(
        cls, night_dir: Path, pending: list[dict[str, Any]], notes: list[str]
    ) -> list[dict[str, Any]]:
        """Hands every pending task queued with `--on` to its node.

        The primary hands nothing over: nodes only compute the model, so a task queued for a node
        before that rule runs here, unless the node already took it (`_settle_named`).

        Args:
            night_dir: The queue directory.
            pending: The night's runnable tasks.
            notes: The morning report's notes, appended to.

        Returns:
            List[Dict[str, Any]]: The tasks now held by another node.
        """
        from dreamference.node.node_job_sender import NodeJobSender
        from dreamference.node.node_pairing import NodePairing

        if NodeSettings.role() == ROLE_PRIMARY:
            return cls._settle_named(night_dir, pending, notes)
        sent = []
        for task in [task for task in pending if task.get("on")]:
            found = NodePairing.fitting(task["on"], NodePairing.paired)
            if len(found) > 1:
                several = NodePairing.several(task["on"], found)
                notes.append(f"{task['id']}: {several} The task stays queued.")
                continue
            record = NodePairing.find(task["on"])
            if record is None:
                NightShiftQueue.transition(
                    night_dir,
                    task["id"],
                    "failed",
                    note=f"{task['on']} is not a paired node",
                    result={
                        "last_message": f"{task['on']} is not a paired node: pair once "
                        f"with `ragon-admin node add {task['on']}`, then "
                        f"queue the task again."
                    },
                )
                continue
            repo = task["repo"]
            slug = NodeJobSender.repo_slug(repo)
            ref = f"{task['base']}:refs/night/{task['id']}"
            pushed = cls._git_with(record, slug, "push", ref, repo)
            if pushed.returncode != 0:
                why = f"could not reach {record['name']} ({pushed.stderr.strip()[-200:]})"
                if SHALLOW_REFUSED in pushed.stderr:
                    why = (
                        f"{record['name']} cannot take the history of a shallow clone "
                        "(run `git fetch --unshallow` in this repository)"
                    )
                notes.append(f"{task['id']}: {why}; the task stays queued for it.")
                continue
            request = cls.request_for(night_dir, task, slug)
            payload = base64.urlsafe_b64encode(json.dumps(request).encode()).decode()
            answer = cls.submit(record, payload)
            reply = cls.json_line(answer.stdout) or {}
            if answer.returncode == SSH_FAILED:
                notes.append(
                    f"{task['id']}: {record['name']} did not answer; the task stays queued for it."
                )
                continue
            if answer.returncode != 0:
                reason = reply.get("error") or answer.stderr.strip()[-300:] or "refused"
                NightShiftQueue.transition(
                    night_dir,
                    task["id"],
                    "failed",
                    note=f"{record['name']} refused it",
                    result={
                        "last_message": f"{record['name']} refused the task: {reason}",
                        "node": record["name"],
                    },
                )
                continue
            fields = {"sent_to": cls._sent_to(record, task)}
            NightShiftQueue.transition(
                night_dir, task["id"], "sent", note=f"handed to {record['name']}", **fields
            )
            if reply.get("note"):
                notes.append(f"{task['id']} on {record['name']}: {reply['note']}")
            sent.append(dict(task, status="sent", **fields))
        return sent

    @classmethod
    def _settle_named(
        cls, night_dir: Path, pending: list[dict[str, Any]], notes: list[str]
    ) -> list[dict[str, Any]]:
        """Decides, on the primary, each task that was queued for a node before nodes took none.

        The node may have taken it while its answer was lost, so it is asked first. A task it holds
        counts as sent, and its result is fetched. One it does not know runs here. When the node
        cannot say, the task stays queued for it: running it here could do the work twice.

        Returns:
            list[dict[str, Any]]: The tasks a node holds.
        """
        held = []
        for task in [task for task in pending if task.get("on")]:
            record, holds, why = cls._ask_holder(task)
            if record is not None and holds:
                fields = {"sent_to": cls._sent_to(record, task)}
                note = f"{record['name']} already holds it"
                if NightShiftQueue.transition(night_dir, task["id"], SENT, note, **fields) == SENT:
                    held.append(dict(task, status=SENT, **fields))
                continue
            if why:
                notes.append(
                    f"{task['id']}: {why}, so it is not known whether that node already works on "
                    f"it; the task waits. To run it here anyway, drop it and queue it again."
                )
                continue
            reason = f"queued for {task['on']}, but nodes only compute the model: it runs here"
            status = NightShiftQueue.transition(night_dir, task["id"], QUEUED, note=reason, on=None)
            if status == QUEUED:
                task["on"] = None
                notes.append(f"{task['id']}: {reason}.")
        return held

    @classmethod
    def _ask_holder(cls, task: dict[str, Any]) -> tuple[dict[str, Any] | None, bool, str]:
        """Asks the node a task names whether it holds it.

        Returns:
            tuple[dict[str, Any] | None, bool, str]: The node's pairing record, whether it holds the
            task, and why that is not known (empty when it is).
        """
        from dreamference.node.node_pairing import NodePairing

        found = NodePairing.fitting(task["on"], NodePairing.paired)
        if len(found) > 1:
            return None, False, NodePairing.several(task["on"], found).rstrip(".")
        record = NodePairing.find(task["on"])
        if record is None:
            return None, False, f"{task['on']} is no longer paired"
        answer = NodePairing.run(record, f"{OP_STATUS} {task['id']}")
        reply = cls.json_line(answer.stdout) or {}
        if answer.returncode == 0 and reply.get("status"):
            return record, True, ""
        if answer.returncode == 1 and reply.get("error") == NO_SUCH_TASK:
            return record, False, ""
        return record, False, f"{record['name']} did not answer about it"

    @classmethod
    def _sent_to(cls, record: dict[str, Any], task: dict[str, Any]) -> dict[str, str]:
        """Where a task went, as its record keeps it: the node, its name and the repository there."""
        from dreamference.node.node_job_sender import NodeJobSender

        slug = NodeJobSender.repo_slug(task["repo"])
        return {"node": record["node"], "name": record["name"], "slug": slug}

    @classmethod
    def nothing_new(cls, night_dir: Path, autofill: bool) -> list[str] | None:
        """The report's note when this node queues no repeating or autofilled task; None elsewhere.

        The note is there only when something would have been queued.
        """
        if NodeSettings.role() != ROLE_SECONDARY:
            return None
        today = date.today()
        templates = NightShiftRecurring.templates(night_dir)
        if not autofill and not any(NightShiftRecurring.due(one, today) for one in templates):
            return []
        return [NOTHING_NEW.format(primary=NodeSettings.primary_name())]

    @classmethod
    def submit(cls, record: dict[str, Any], payload: str) -> subprocess.CompletedProcess:
        """Sends one `night-submit`: the request as its argument while that is short, else on stdin.

        A longer one goes on standard input (`night-submit -`). A node older than that reads only the
        argument and refuses `-` as bad base64; it is then sent as the argument, as before.

        Args:
            record: The node's pairing record.
            payload: The request, URL-safe base64 of its JSON.

        Returns:
            subprocess.CompletedProcess: The node's answer.
        """
        from dreamference.node.node_pairing import NodePairing

        if len(OP_SUBMIT) + 1 + len(payload) <= ARGUMENT_LIMIT:
            return NodePairing.run(record, f"{OP_SUBMIT} {payload}")
        answer = NodePairing.run(record, f"{OP_SUBMIT} {STDIN_ARGUMENT}", input_text=payload)
        reply = cls.json_line(answer.stdout) or {}
        if answer.returncode not in (0, SSH_FAILED) and OLD_NODE_WORD in str(
            reply.get("error", "")
        ):
            return NodePairing.run(record, f"{OP_SUBMIT} {payload}")
        return answer

    @classmethod
    def request_for(cls, night_dir: Path, task: dict[str, Any], slug: str) -> dict[str, Any]:
        """Builds what is sent to the node for one task.

        Args:
            night_dir: The queue directory.
            task: The task as queued here.
            slug: Its repository's name on the node.

        Returns:
            Dict[str, Any]: The request: the task, its base commit and test, the `/airgapped`
            level it runs at here (the node applies the stricter of that and its own), and the
            git identity the node commits the result as.
        """
        from dreamference.night_shift.night_shift_task_run import NightShiftTaskRun
        from dreamference.node.node_identity import NodeIdentity

        repo = Path(task["repo"])
        level = NightShiftTaskRun.airgapped_level(repo, None, night_dir.parent, repo)

        def git(key):
            return SafeGit.run(["config", key], repo).stdout.strip()

        return {
            "id": task["id"],
            "repo": slug,
            "base": task["base"],
            "task": task["task"],
            "test": task.get("test"),
            "airgapped": level,
            "author": {"name": git("user.name"), "email": git("user.email")},
            "sender": NodeIdentity.read() or "",
            "sender_name": socket.gethostname(),
        }

    @classmethod
    def collect(
        cls,
        night_dir: Path,
        sent: list[dict[str, Any]],
        end: datetime,
        notes: list[str],
        wait: bool,
    ) -> None:
        """Ask each node about the tasks sent to it and bring back what finished.

        Forwards a `/night drop`, and fetches every finished task's branch and result.

        Args:
            night_dir: The queue directory.
            sent: The tasks other nodes hold.
            end: When this run's window closes.
            notes: The morning report's notes, appended to.
            wait: Keep asking, every two minutes, until each has finished or the window closes.
        """
        from dreamference.node.node_pairing import NodePairing

        waiting = [task["id"] for task in sent]
        silent: set = set()
        while waiting:
            for task_id in list(waiting):
                task = NightShiftQueue.read(night_dir, task_id)
                if task is None or task.get("status") not in SENT_STATUSES:
                    waiting.remove(task_id)
                    continue
                target = task.get("sent_to") or {}
                record = NodePairing.find(target.get("node") or task.get("on", ""), browse=False)
                if record is None:
                    waiting.remove(task_id)
                    notes.append(
                        f"{task_id}: {target.get('name') or task.get('on')} is no longer paired, so its "
                        f"result cannot be fetched."
                    )
                    continue
                if task.get("status") == CANCEL_REQUESTED:
                    NodePairing.run(record, f"night-cancel {task_id}")
                answer = NodePairing.run(record, f"night-status {task_id}")
                status = cls.json_line(answer.stdout)
                if answer.returncode != 0 or status is None:
                    if record["name"] not in silent:
                        notes.append(
                            f"{record['name']} did not answer about its tasks; they stay sent."
                        )
                        silent.add(record["name"])
                    waiting.remove(task_id)
                    continue
                if status.get("status") in FINAL_STATUSES:
                    cls._bring_back(night_dir, task, record, status)
                    waiting.remove(task_id)
            if not wait or not waiting or datetime.now().astimezone() >= end:
                break
            cls.sleep(min(POLL_S, max(1.0, end.timestamp() - time.time())))

    @staticmethod
    def _git_with(
        record: dict[str, Any], slug: str, verb: str, ref: str, repo: str
    ) -> subprocess.CompletedProcess:
        """Pushes or fetches `ref`; a node that cannot be asked fails this task's transfer alone."""
        from dreamference.node.node_job_sender import NodeJobSender

        try:
            url = NodeJobSender.git_url(record, slug)
        except LookupError as error:
            return subprocess.CompletedProcess([], SSH_FAILED, "", str(error))
        return SafeGit.run(
            [verb, "--quiet", url, ref], repo, env=NodeJobSender.git_environment(record)
        )

    @classmethod
    def _bring_back(
        cls, night_dir: Path, task: dict[str, Any], record: dict[str, Any], status: dict[str, Any]
    ) -> None:
        """Fetches a finished task's branch and copies its result into this machine's record."""
        from dreamference.node.node_job_sender import NodeJobSender
        from dreamference.node.node_pairing import NodePairing

        result = dict(status.get("result") or {})
        result["node"] = record["name"]
        branch = result.get("branch")
        if branch:
            slug = (task.get("sent_to") or {}).get("slug") or NodeJobSender.repo_slug(task["repo"])
            ref = f"+refs/heads/{branch}:refs/heads/{branch}"
            fetched = cls._git_with(record, slug, "fetch", ref, task["repo"])
            if fetched.returncode != 0:
                result.pop("branch", None)
                result["last_message"] = (
                    f"the task finished on {record['name']}, but its branch could not be "
                    f"fetched: {fetched.stderr.strip()[-200:]}"
                )
                NightShiftQueue.transition(
                    night_dir, task["id"], "sent", note="fetch failed", result=result
                )
                return
            stat = SafeGit.run(
                ["diff", "--stat", f"{task['base']}..{branch}"], task["repo"]
            ).stdout.rstrip()
            if stat:
                result["diff_stat"] = stat
        NodePairing.run(record, f"night-fetched {task['id']}")
        NightShiftQueue.transition(
            night_dir,
            task["id"],
            status["status"],
            note=f"came back from {record['name']}",
            result=result,
        )

    @classmethod
    def json_line(cls, text: str) -> dict[str, Any] | None:
        """Args: text: A node's answer.

        Returns:
            Optional[Dict[str, Any]]: Its last JSON object line, or None.
        """
        for line in reversed((text or "").splitlines()):
            if line.startswith("{"):
                try:
                    parsed = json.loads(line)
                except ValueError:
                    return None
                return parsed if isinstance(parsed, dict) else None
        return None

    # -- the node ----------------------------------------------------------------------------------

    @classmethod
    def serve(cls, operation: str, arguments: list[str]) -> int:
        """Carries out a night request from a paired node: submit, status, cancel, fetched.

        Args:
            operation: `night-submit`, `night-status`, `night-cancel` or `night-fetched`.
            arguments: Its arguments; `night-submit -` reads the request from standard input.

        Returns:
            int: 0, 1 when there is no such task, 2 for a refused request.
        """
        from dreamference.node.node_job import JOB_ID
        from dreamference.node.node_serve import REFUSAL

        if operation == OP_SUBMIT and len(arguments) == 1:
            encoded = arguments[0]
            if encoded == STDIN_ARGUMENT:
                encoded = sys.stdin.read(MAX_REQUEST_CHARS + 1).strip()
            try:
                if len(encoded) > MAX_REQUEST_CHARS:
                    raise ValueError(f"a request is at most {MAX_REQUEST_CHARS} characters")
                request = json.loads(base64.urlsafe_b64decode(encoded.encode()))
                reply = cls.accept(request)
            except (ValueError, TypeError, RecursionError) as error:
                _say(json.dumps({"error": str(error)}))
                return 2
            _say(json.dumps(reply))
            return 0
        if (
            operation in ("night-status", "night-cancel", "night-fetched")
            and len(arguments) == 1
            and JOB_ID.fullmatch(arguments[0])
        ):
            status = cls.status(arguments[0])
            if status is None:
                _say(json.dumps({"error": NO_SUCH_TASK}))
                return 1
            if operation == OP_STATUS:
                _say(json.dumps(status))
                return 0
            if operation == OP_CANCEL:
                _say(json.dumps({"status": cls.cancel(arguments[0])}))
                return 0
            NightShiftQueue.update(
                NightShiftQueue.night_dir(),
                arguments[0],
                lambda record: record.setdefault("fetched", NightShiftQueue.now()),
            )
            _say(json.dumps({"status": status["status"]}))
            return 0
        _say(REFUSAL, error=True)
        return 2

    @classmethod
    def status(cls, task_id: str) -> dict[str, Any] | None:
        """What `night-status` answers about a task another machine queued here.

        Args:
            task_id: The task's id.

        Returns:
            Optional[Dict[str, Any]]: Its `status`, `result` and `attempts`; None when the id is
            not one of a task from another node (the owner's own tasks are never told).
        """
        from dreamference.node.node_job import JOB_ID

        if not JOB_ID.fullmatch(task_id):
            return None
        task = NightShiftQueue.read(NightShiftQueue.night_dir(), task_id)
        if task is None or not task.get("remote"):
            return None
        return {key: task.get(key) for key in ("status", "result", "attempts")}

    @classmethod
    def _held(
        cls, night_dir: Path, task_id: str, base: str, text: str, sender: str
    ) -> dict[str, Any]:
        """Answers the same task sent again after its answer was lost (ssh 255); refuses another one."""
        existing = NightShiftQueue.read(night_dir, task_id) or {}
        if (
            existing.get("base"),
            existing.get("task"),
            (existing.get("remote") or {}).get("sender"),
        ) != (base, text, sender):
            raise ValueError(
                f"a task {task_id} already exists on this node; queue it again for a new id"
            )
        return {"status": existing.get("status") or "queued", "note": "this node already holds it"}

    @classmethod
    def _place_for(cls, night_dir: Path, task_id: str) -> Path:
        """The file of a task sent here; a node takes no new one, only what it already holds."""
        path = night_dir / "tasks" / f"{task_id}.json"
        if not path.exists() and NodeSettings.role() == ROLE_SECONDARY:
            raise ValueError(NODE_REFUSED.format(primary=NodeSettings.primary_name()))
        return path

    @classmethod
    def accept(cls, request: dict[str, Any]) -> dict[str, Any]:
        """Queues a task from another machine in this node's own Night Shift queue.

        Everything here came from another machine.

        Args:
            request: What the sender built (`request_for`).

        Returns:
            Dict[str, Any]: `status`, and a `note` saying when the task will be worked.

        Raises:
            ValueError: With the reason, when the task cannot be accepted.
        """
        from dreamference.node.node_job import COMMIT, JOB_ID, NodeJob

        if not isinstance(request, dict):
            raise ValueError("a task is a JSON object")
        task_id = str(request.get("id") or "")
        if not JOB_ID.fullmatch(task_id):
            raise ValueError("not a task id")
        night_dir = NightShiftQueue.night_dir()
        path = cls._place_for(night_dir, task_id)
        repo = NodeJob.repo_path(str(request.get("repo") or ""))
        base = str(request.get("base") or "")
        if not COMMIT.fullmatch(base):
            raise ValueError("a task names its base commit as a full hash")
        text = request.get("task")
        if not isinstance(text, str) or not text.strip() or len(text) > MAX_TASK_CHARS:
            raise ValueError(f"a task is text of at most {MAX_TASK_CHARS} characters")
        test = request.get("test")
        if test is not None and not isinstance(test, str):
            raise ValueError("the test command is a string")
        known = SafeGit.run(["cat-file", "-e", f"{base}^{{commit}}"], git_dir=repo)
        if known.returncode != 0:
            raise ValueError("the base commit was not pushed to this node before the task was sent")
        # Refused now rather than failed at night: code from another machine never runs unsandboxed.
        blocked = NodeJob.sandbox_blocker()
        if blocked:
            raise ValueError(blocked)
        path.parent.mkdir(parents=True, exist_ok=True)
        if path.exists():
            return cls._held(night_dir, task_id, base, text, str(request.get("sender") or "")[:100])
        raw_author = request.get("author")
        author: dict = raw_author if isinstance(raw_author, dict) else {}
        now = NightShiftQueue.now()
        record = {
            "id": task_id,
            "repo": str(repo),
            "base": base,
            "branch": f"night/{task_id}",
            "task": text,
            "test": test or None,
            "model_at_add": None,
            "status": "queued",
            "history": [
                {
                    "at": now,
                    "status": "queued",
                    "note": f"from {str(request.get('sender_name') or '?')[:80]}",
                }
            ],
            "attempts": 0,
            "nudges": 0,
            "session": None,
            "result": None,
            "airgapped": NodeJob.stricter(
                str(request.get("airgapped") or "off"), NodeJob.node_airgap_level()
            ),
            "author": {
                "name": str(author.get("name") or "Ragon Night Shift")[:100],
                "email": str(author.get("email") or "ragon-night@localhost")[:200],
            },
            "remote": {
                "sender": str(request.get("sender") or "")[:100],
                "sender_name": str(request.get("sender_name") or "")[:100],
            },
        }
        staging = path.parent / f".{task_id}.{os.getpid()}.tmp"
        staging.write_text(
            json.dumps(record, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
        )
        try:
            os.link(staging, path)
        except FileExistsError:
            raise ValueError(f"a task {task_id} already exists on this node") from None
        finally:
            staging.unlink(missing_ok=True)
        cls.prune()
        return {"status": "queued", "note": cls.start_runner()}

    @classmethod
    def start_runner(cls) -> str:
        """Start this node's night run now if it may.

        That is when its window is open and nothing holds its runner lock, so a task handed
        over during the sender's night is worked the same night.

        Returns:
            str: What will happen to the task, for the sender's report.
        """
        from dreamference.night_shift.night_shift_scheduler import UNIT, NightShiftScheduler
        from dreamference.night_shift.night_shift_settings import NightShiftSettings

        if not NightShiftScheduler.is_enabled():
            return (
                "Night Shift is not enabled on this node (`ragon-admin night enable` there), so the task "
                "waits until a night run is started there"
            )
        if NightShiftQueue.runner_active():
            return (
                f"{NightShiftQueue.runner_holder() or 'a run'} is in progress there; "
                "the task waits for the next night"
            )
        try:
            start, end = NightShiftSettings.parse_window(NightShiftScheduler.configured_window())
        except ValueError:
            return "this node's Night Shift window could not be read; the task waits for its next night run"
        now = datetime.now().time()
        inside = (start <= now < end) if start <= end else (now >= start or now < end)
        if not inside:
            return "outside this node's window; the task is worked in its next night run"
        from dreamference.node.node_job import NodeJob

        # Reached through a forced command, which has no session: the user's bus is found as a
        # job's unit finds it.
        if (NightShiftScheduler.unit_dir() / f"{UNIT}.timer").exists():
            cmd = ["systemctl", "--user", "start", "--no-block", f"{UNIT}.service"]
        else:
            cmd = [
                "systemd-run",
                "--user",
                "--no-block",
                "--collect",
                f"--unit={UNIT}-remote",
                NightShiftScheduler.admin_executable(),
                "night",
                "run",
                "--until",
                f"{end:%H:%M}",
            ]
        started = subprocess.run(
            cmd,
            capture_output=True,
            text=True,
            env=NodeJob.user_bus_environment(),
            check=False,
        )
        if started.returncode != 0:
            return f"could not start this node's night run ({started.stderr.strip()[-120:]}); the task waits"
        return "this node's night run was started for it"

    @classmethod
    def cancel(cls, task_id: str) -> str:
        """Args: task_id: A task from another machine.

        Returns:
            str: Its status after the request: `cancelled`, `cancel-requested`, or what it was.
        """

        def change(record: dict[str, Any]) -> str:
            if record.get("status") in ("queued", "interrupted"):
                NightShiftQueue.set_status(record, "cancelled", "dropped by the sender")
            elif record.get("status") == RUNNING:
                NightShiftQueue.set_status(record, "cancel-requested", "dropped by the sender")
            return record["status"]

        return NightShiftQueue.update(NightShiftQueue.night_dir(), task_id, change)

    @classmethod
    def task_home(cls, task_id: str) -> Path:
        """Args: task_id: A task from another machine.

        Returns:
            Path: Its own `CODEX_HOME` on this node, `~/.ragon/jobs/<id>/home`: the only part of
            the home folder its `ragon exec` sees, kept across the nudges and nights of the task.
        """
        from dreamference.node.node_job import NodeJob

        return NodeJob.job_dir(task_id) / "home"

    @classmethod
    def prune(cls, now: datetime | None = None) -> list[str]:
        """Removes finished tasks from other machines that are past their keep.

        the record, its logs, its `CODEX_HOME`, the branch and the pushed ref.

        Args:
            now: The time to compare with; the current time by default.

        Returns:
            List[str]: The ids removed.
        """
        import shutil

        from dreamference.node.node_job import NodeJob

        now = now or datetime.now().astimezone()
        night_dir = NightShiftQueue.night_dir()
        removed = []
        for task in NightShiftQueue.tasks(night_dir):
            if not task.get("remote") or task.get("status") not in FINAL_STATUSES:
                continue
            last = (task.get("history") or [{}])[-1].get("at")
            try:
                keep_from = datetime.fromisoformat(task.get("fetched") or last)
            except (TypeError, ValueError):
                continue
            if keep_from + (KEEP_AFTER_FETCH if task.get("fetched") else KEEP_UNFETCHED) > now:
                continue
            repo = task.get("repo") or ""
            if Path(repo).is_dir():
                for ref in (f"refs/heads/{task.get('branch')}", f"refs/night/{task['id']}"):
                    SafeGit.run(["update-ref", "-d", ref], git_dir=repo)
            for path in (
                night_dir / "tasks" / f"{task['id']}.json",
                night_dir / "tasks" / f"{task['id']}.lock",
            ):
                path.unlink(missing_ok=True)
            for log in (
                (night_dir / "logs").glob(f"{task['id']}.*")
                if (night_dir / "logs").is_dir()
                else []
            ):
                log.unlink(missing_ok=True)
            shutil.rmtree(NodeJob.job_dir(task["id"]), ignore_errors=True)
            removed.append(task["id"])
        return removed
