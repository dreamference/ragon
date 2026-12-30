"""The node side of a cloud task (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.5 and RS-1).

A node that takes a job clones the environment's repository into a fresh worktree, runs the setup
script and the prompt with `ragon exec`, collects the diff, reports it to the primary and removes
everything it made. The container ends before the report, the folders are removed after it: until the
report is stored or delivered they are the only other copy of the result.

RS-1 (isolation): two tasks never share a worktree, a home directory or a network namespace. Each
task gets its own folder under the node's jobs root (made with `mkdir`, never reused, mode 0700), its
own `home`, and its own network namespace name. On Linux the commands run in a fresh container
(podman's or docker's, with no network and nothing of the node but the task's two folders); on macOS and Windows
they run in the node's own sandbox, with the same folders and the same scrubbed environment.

The processes and the namespace are behind seams (`Runner`, the namespace callables) so the flow runs
against stand-ins in tests. Fail closed: a malformed job, a path that escapes the root, an id in use
or a failing step ends the job as failed and still cleans up; nothing falls back to running on the
node's own folders.
"""

import contextlib
import re
from collections.abc import Callable
from typing import Any, Final

from dreamference.remote.cloud_task_isolation import Isolation
from dreamference.remote.cloud_task_outcome import Outcome
from dreamference.remote.cloud_task_result import Result
from dreamference.remote.cloud_task_rules import (
    BRANCH_RE,
    DIFF_LIMIT,
    GIT_SAFE,
    ID_RE,
    PARENT,
    PROMPT_LIMIT,
    SETUP_LIMIT,
    STEP_TIMEOUT_S,
    TURN_LIMIT,
    bounded_text,
    repo_url_ok,
)
from dreamference.remote.cloud_task_sandbox import Sandbox
from dreamference.remote.cloud_task_space import Space
from dreamference.remote.cloud_task_step import OUTPUT_LIMIT, TIMED_OUT, TOO_MUCH_OUTPUT
from dreamference.remote.cloud_task_storage import DISK_FULL, NOT_STORED, Storage
from dreamference.vllm_server.model_gate_cloud import (
    MODEL_TOKEN,
    STARTING_DIFF,
    STARTING_DIFF_LIMIT,
    model_token_ok,
)

STATUS_HINT: Final[str] = "`ragon-admin cloud status` on the primary says what is missing."
OBJECT_ID: Final[str] = r"(?:[0-9a-f]{40}|[0-9a-f]{64})"
NOT_STARTED: Final[int] = 125  # podman's and docker's own code for a container that did not start
RUNTIME_SAID: Final[tuple[str, ...]] = ("Error:", "docker:", "Unable to find image")
Runner = Callable[..., Result]  # (argv, *, cwd, env, stdin, timeout) -> Result


class NodeJob:
    """Runs one job document to its report."""

    def __init__(self, isolation: Isolation, sandbox: Sandbox, runner: Runner) -> None:
        """Set up with the node's isolation, sandbox and process runner."""
        self.isolation = isolation
        self.sandbox = sandbox
        self.runner = runner

    @classmethod
    def valid(cls, job: object) -> str | None:  # noqa: PLR0911
        """None when the job is well formed; otherwise the reason it is refused."""
        if not isinstance(job, dict):
            return "The job is not a document."
        if not isinstance(job.get("task_id"), str) or not ID_RE.fullmatch(job["task_id"]):
            return "Bad task id."
        if not repo_url_ok(job.get("repo_url")):
            return "The repository URL is not allowed."
        branch = job.get("branch")
        if not isinstance(branch, str) or not BRANCH_RE.fullmatch(branch) or PARENT in branch:
            return "Bad branch."
        prompt, setup = job.get("prompt"), job.get("setup_script", "")
        if not isinstance(prompt, str) or not prompt or not bounded_text(prompt, PROMPT_LIMIT):
            return "Bad prompt."
        if not isinstance(setup, str) or not bounded_text(setup, SETUP_LIMIT):
            return "Bad setup script."
        if MODEL_TOKEN in job and not model_token_ok(job[MODEL_TOKEN]):
            return "Bad model sign-in."
        if STARTING_DIFF in job:
            patch = job[STARTING_DIFF]
            if (
                not isinstance(patch, str)
                or not patch
                or not bounded_text(patch, STARTING_DIFF_LIMIT)
            ):
                return "Bad starting patch."
        return None

    def step(
        self, space: Space, command: list[str], stdin: str = "", *, sandboxed: bool = True
    ) -> Result:
        """Run one command with the scrubbed environment; a crash of the runner is a failed step."""
        try:
            # Wrapping is inside the try: a platform with no sandbox fails the step, it never runs bare.
            argv = self.sandbox.wrap(space, command) if sandboxed else command
            # On Linux a wrapped command is the container runtime's, which needs the node's own home.
            contained = sandboxed and self.sandbox.linux
            return self.runner(
                argv,
                cwd=str(space.root if contained else space.work),
                env=self.sandbox.runtime_environment(space)
                if contained
                else self.sandbox.environment(space),
                stdin=stdin,
                timeout=STEP_TIMEOUT_S,
            )
        except Exception as error:  # noqa: BLE001
            return Result(1, "", f"{type(error).__name__}")

    def failed(self, result: Result, what: str, error: str) -> str:
        """Why a step failed, in words that say what to do where that is known.

        Args:
            result: What the step did.
            what: The step, as a sentence starts.
            error: What is said of a failure of the step itself.
        """
        if result.err == TIMED_OUT:
            return f"{what} did not finish within {STEP_TIMEOUT_S / 60:.0f} minutes."
        if result.err == TOO_MUCH_OUTPUT:
            return f"{what} was ended: it printed more than {OUTPUT_LIMIT >> 20} MB."
        if Storage.full_at(self.isolation.root):
            return DISK_FULL
        if (
            self.sandbox.linux
            and result.code == NOT_STARTED
            and result.err.startswith(RUNTIME_SAID)
        ):
            return f"The task's container did not start. {STATUS_HINT}"
        return error

    def run(self, job: object, send: Callable[[dict[str, Any]], bool]) -> Outcome:
        """Run the job and `send` the report; the space is removed once the report is safe.

        Args:
            job: The job document the primary handed over.
            send: Stores the report document or delivers it to the primary; True when it is safe.

        Returns:
            Outcome: What the task came to (a failure when the job was refused or a step failed).
        """
        reason = self.valid(job)
        if reason is None and not self.sandbox.ready():
            # Fail closed before any clone: no sandbox here means no task on the node's folders.
            reason = f"This node cannot isolate a task yet. {STATUS_HINT}"
        document: dict[str, Any] = job if isinstance(job, dict) else {}
        outcome = Outcome(FAILED, error=reason) if reason else None
        space = None if reason else self.isolation.create(document["task_id"])
        if not reason and space is None:
            full = Storage.full_at(self.isolation.root)
            unmade = f"No isolated space could be made. {STATUS_HINT}"
            outcome = Outcome(FAILED, error=DISK_FULL if full else unmade)
        try:
            if outcome is None and space is not None:
                outcome = self.execute(space, document)
        except BaseException:
            self.remove(space)
            raise
        assert outcome is not None
        if space is not None:
            with contextlib.suppress(OSError):
                self.isolation.end(space)
        if not send(outcome.document()):
            # The folders stay: the node's next pass clears them (`CloudJobConsumer.recover`).
            return Outcome(FAILED, outcome.turns, error=NOT_STORED)
        self.remove(space)
        return outcome

    def remove(self, space: Space | None) -> None:
        """Remove a task's space; a tree that cannot be removed must not lose the task's report."""
        if space is not None:
            with contextlib.suppress(OSError):
                self.isolation.release(space)

    def execute(self, space: Space, job: dict[str, Any]) -> Outcome:
        """Sign in, clone, set up, run the prompt, take the diff."""
        try:
            self.sandbox.prepare(job.get(MODEL_TOKEN))
        except ValueError:
            return Outcome(FAILED, error="The task's way to the model was not started.")
        clone = [
            *GIT_SAFE,
            "clone",
            "--no-local",
            "--single-branch",
            "--branch",
            job["branch"],
            "--",
            job["repo_url"],
            ".",
        ]
        cloned = self.step(space, clone, sandboxed=False)
        if cloned.code != 0:
            full = Storage.full_text(cloned.err)
            error = DISK_FULL if full else self.failed(cloned, "The clone", "The clone failed.")
            return Outcome(FAILED, error=error)
        # The clone ran on the node's side of the container (it needs the forge); everything after
        # runs in the task's sandbox.
        revision = self.step(space, [*GIT_SAFE, "rev-parse", "--verify", "HEAD^{commit}"])
        baseline = revision.out.removesuffix("\n")
        if revision.code or re.fullmatch(OBJECT_ID, baseline) is None:
            unverified = "The initial checkout could not be verified."
            error = self.failed(revision, "The check of the initial checkout", unverified)
            return Outcome(FAILED, error=error)
        if patch := job.get(STARTING_DIFF):
            applied = self.apply_starting_diff(space, patch)
            if applied is None:
                return Outcome(FAILED, error="The starting patch could not be applied.")
            baseline = applied
        return self.run_prompt(space, job, baseline)

    def run_prompt(self, space: Space, job: dict[str, Any], baseline: str) -> Outcome:
        """Run the setup and prompt, then collect changes since the task's starting tree."""
        setup = job.get("setup_script", "")
        ready = self.step(space, ["sh", "-s"], setup) if setup else Result(0)
        if ready.code != 0:
            error = self.failed(ready, "The setup script", "The setup script failed.")
            return Outcome(FAILED, error=error)
        # On Linux the container is the sandbox: it has no network, no rights and only the task's
        # folders, and `ragon` cannot make its own inside one (docker allows no namespaces there).
        inside = ["--sandbox", "danger-full-access"] if self.sandbox.linux else []
        run = self.step(space, ["ragon", "exec", *inside, "-"], job["prompt"])
        turns = [{"role": "user", "text": job["prompt"]}]
        display = run.out.encode(errors="surrogateescape").decode(errors="replace")
        if not bounded_text(display, TURN_LIMIT):
            return Outcome(FAILED, turns, error="The command output is too large or invalid.")
        if display.strip():
            turns.append({"role": "assistant", "text": display})
        if run.code != 0:
            return Outcome(FAILED, turns, error=self.failed(run, "The task", "ragon exec failed."))
        return self.collect_diff(space, baseline, turns)

    def apply_starting_diff(self, space: Space, patch: str) -> str | None:
        """Apply the patch inside the sandbox and snapshot the tree the client already has."""
        if self.step(space, [*GIT_SAFE, "apply", "--index", "-"], patch).code:
            return None
        tree = self.step(space, [*GIT_SAFE, "write-tree"])
        baseline = tree.out.removesuffix("\n")
        return baseline if tree.code == 0 and re.fullmatch(OBJECT_ID, baseline) else None

    def collect_diff(self, space: Space, baseline: str, turns: list[dict[str, str]]) -> Outcome:
        """Stage the final tree and compare it with the original checkout."""
        staged = self.step(space, [*GIT_SAFE, "add", "-A"])
        if staged.code:
            error = self.failed(staged, "Taking the diff", "The changes could not be staged.")
            return Outcome(FAILED, turns, error=error)
        shown = self.step(
            space,
            [
                *GIT_SAFE,
                "--no-replace-objects",
                "diff",
                "--cached",
                "--binary",
                "--no-ext-diff",
                "--no-textconv",
                baseline,
                "--",
            ],
        )
        if shown.code != 0:
            if shown.err == TOO_MUCH_OUTPUT:
                return Outcome(FAILED, turns, error="The diff is too large.")
            error = self.failed(shown, "Taking the diff", "The diff could not be taken.")
            return Outcome(FAILED, turns, error=error)
        try:
            diff_size = len(shown.out.encode())
        except UnicodeEncodeError:
            return Outcome(FAILED, turns, error="The diff contains non-UTF-8 bytes.")
        if diff_size > DIFF_LIMIT:
            return Outcome(FAILED, turns, error="The diff is too large.")
        return Outcome(COMPLETED, turns, shown.out)


COMPLETED: Final[str] = "completed"
FAILED: Final[str] = "failed"
