"""Sending a job to another node (specs/DREAMFERENCE_RAGON_NODE.md §13.3).

`ragon-admin node run|jobs|logs|cancel|fetch`.

The sender pushes `HEAD` to the node over the pairing, asks for the job, and shows its output;
when it ends, the branch the node committed is fetched back, and the files the job kept under
`--out` are copied to `$CODEX_HOME/jobs/received/<id>/`. Nothing lands in this checkout until the
user merges it, and uncommitted changes are not sent. Once the result is here the node is told,
which starts its shorter keep (§13.7).
"""

import base64
import contextlib
import hashlib
import json
import os
import random
import subprocess
import sys
import tarfile
import tempfile
import time
from collections.abc import Iterator
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime
from pathlib import Path
from typing import IO, Any, Final

from dreamference.config.file_lock import FileLock
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_job import (
    DEFAULT_MEMORY,
    DEFAULT_TIME,
    FINAL_STATUSES,
    JOB_ID,
    NodeJob,
)
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_received_tar import NodeReceivedTar
from dreamference.runner.safe_git import SafeGit

SLUG_SAFE_PUNCTUATION: Final[str] = "._-"
WINDOWS_OS_NAME: Final[str] = "nt"
IPV6_SEPARATOR: Final[str] = ":"
SSH_CONNECTION_LOST: Final[int] = 255
SUBMIT_REFUSED: Final[int] = 2
STATUS_FAILED: Final[str] = "failed"
OUT_FILES: Final[str] = "out_files"
NO_OUT_MESSAGE: Final[bytes] = b"this job kept no --out files"
COMMAND_SEPARATOR: Final[str] = "--"
OPTION_ASSIGN: Final[str] = "="

# In a sent job's record, both as the node told them: until when it keeps the job, and that its list
# no longer has it. Only the second leaves a job out: a stamp of the node's clock is never compared
# with this machine's.
PRUNE_AFTER: Final[str] = "prune_after"
GONE: Final[str] = "gone"
# When the list that a record's note comes from was asked for, on this machine's clock.
SEEN: Final[str] = "seen_at"
# The picker asks its nodes for their lists at once. One that is not found, or says nothing, for this
# long counts as off (`NodePairing.run` gives the search for a listed node the same limit).
PICKER_TIMEOUT_S: Final[int] = 5
# A record is written before its request reaches the node, so a young one may not be listed yet.
SUBMIT_GRACE_S: Final[int] = 3600


def _say(text: str) -> None:
    """Write one line of user output to stdout.

    Args:
        text: The line, without its newline.
    """
    sys.stdout.write(text + "\n")


class NodeJobSender:
    """The sending side of a remote job."""

    @classmethod
    def sent_dir(cls) -> Path:
        """`~/.config/dreamference/nodes/jobs`.

        Which node each job went to, and from which repository.
        """
        return NodePairing.nodes_dir() / "jobs"

    @classmethod
    def received_dir(cls, job_id: str) -> Path:
        """Args: job_id: A job sent from this machine.

        Returns:
            Path: Where its `--out` files are put: `$CODEX_HOME/jobs/received/<id>`.
        """
        codex_home = os.environ.get("CODEX_HOME") or str(Path("~/.ragon").expanduser())
        return Path(codex_home) / "jobs" / "received" / job_id

    @classmethod
    def repo_slug(cls, repo: str) -> str:
        """Args: repo: A repository's root on this machine.

        Returns:
            str: Its name on the node: the folder name and a digest of this machine and the
            path, so two checkouts of the same name do not share a job repository.
        """
        if os.name == WINDOWS_OS_NAME and repo.startswith("/"):
            resolved = repo.rstrip("/") or "/"
            raw_name = resolved.rsplit("/", 1)[-1]
        else:
            resolved = os.path.realpath(repo).removeprefix("\\\\?\\")
            raw_name = Path(resolved).name
        digest = hashlib.sha1(f"{NodeIdentity.read() or ''}:{resolved}".encode()).hexdigest()[:10]
        # The node takes ASCII names that begin with a letter or a digit (`node_job.REPO_SLUG`).
        name = "".join(
            c if (c.isascii() and c.isalnum()) or c in SLUG_SAFE_PUNCTUATION else "-"
            for c in raw_name
        )
        name = name.strip(".-").lstrip("._-")
        # A run of dots is not accepted by the node's repository name check.
        name = ".".join(part for part in name.split(".") if part)
        return f"{name or 'repo'}-{digest}"[:80]

    @classmethod
    def new_id(cls) -> str:
        """A job id, `<date>-<time>-<3 hex>`, the shape of a Night Shift task id."""
        return f"{datetime.now():%Y%m%d-%H%M}-{random.randrange(0x1000):03x}"

    @classmethod
    def git_url(cls, record: dict[str, Any], slug: str) -> str:
        """Args: record: The paired node's record. slug: The repository's name on the node.

        Returns:
            str: The URL git pushes to and fetches from; the node's `serve-job` maps it to its
            job repository.
        """
        NodePairing.check_old_pairing(record)  # git goes to the node without `ssh_command`
        address = NodePairing.resolve(record)
        if address is None:
            raise LookupError(
                f"{record['name']} is not on the network: no node answering a browse carries its id, "
                f"so its remembered address was not tried."
            )
        host = f"[{address}]" if IPV6_SEPARATOR in address else address
        return f"ssh://{record['user']}@{host}:{record.get('ssh_port') or 22}/jobs/{slug}.git"

    @classmethod
    def git_environment(cls, record: dict[str, Any]) -> dict[str, str]:
        """Args: record: The paired node's record.

        Returns:
            Dict[str, str]: The environment in which git reaches the node through the pairing
            key and its pinned host key, and never asks anything.
        """
        import shlex

        options = NodePairing.ssh_options(record)
        # The port is in the URL, and git passes it to ssh itself.
        at = options.index("-p")
        options = options[:at] + options[at + 2 :]
        return dict(
            os.environ, GIT_SSH_COMMAND=shlex.join(["ssh", *options]), GIT_TERMINAL_PROMPT="0"
        )

    @classmethod
    def compose(
        cls,
        repo: str,
        commit: str,
        command: list[str],
        memory: str | None,
        time_limit: str | None,
        test: str | None,
        gpu: bool = False,
        setup: str | None = None,
        out: str | None = None,
        binds: list[str] | None = None,
    ) -> dict[str, Any]:
        """Builds the request sent to the node.

        The memory cap and the time limit are always in it: Night Shift's defaults when the user
        gave none.

        Args:
            repo: The repository's root.
            commit: The commit the job runs at.
            command: The command.
            memory: `--memory`, or None for the default.
            time_limit: `--time`, or None for the default.
            test: `--test`, the command that decides pass or fail.
            gpu: `--gpu`; sent so that the node refuses it by its own rule.
            setup: `--setup`, the command that builds the job's environment.
            out: `--out`, a folder the job writes that comes back as files, not as a commit.
            binds: `--bind`, paths on the node bound read-only (the node decides which it allows).

        Returns:
            Dict[str, Any]: The request.
        """
        from dreamference.config import DreamferenceConfig

        # The stricter of this instance's file and the launcher's two: the repository's
        # dreamference.toml, which the agent can write, never loosens the user-level file.
        try:
            level = NodeJob.stricter(
                DreamferenceConfig().ragon_airgapped,
                DreamferenceConfig.resolve_airgapped_level(),
            )
        except Exception:
            level = "on"
        return {
            "id": cls.new_id(),
            "repo": cls.repo_slug(repo),
            "commit": commit,
            "command": list(command),
            "memory": memory or DEFAULT_MEMORY,
            "time": time_limit or DEFAULT_TIME,
            "test": test,
            "gpu": bool(gpu),
            "airgapped": level,
            "sender": NodeIdentity.read() or "",
            "setup": setup,
            "out": out,
            "binds": list(binds or []),
            "author": {
                "name": cls._git(repo, "config", "user.name").stdout.strip(),
                "email": cls._git(repo, "config", "user.email").stdout.strip(),
            },
        }

    @classmethod
    def run(
        cls,
        name: str,
        command: list[str],
        memory: str | None = None,
        time_limit: str | None = None,
        test: str | None = None,
        gpu: bool = False,
        cwd: str | None = None,
        setup: str | None = None,
        out: str | None = None,
        binds: list[str] | None = None,
    ) -> int:
        """Runs a command on another node, in the current repository at HEAD.

        Args:
            name: The paired node.
            command: The command and its arguments.
            memory: The job's memory cap (default 8G).
            time_limit: The job's time limit (default 90m).
            test: A command that decides pass or fail, run after the job's own.
            gpu: Ask for the GPU (refused by the node for now).
            cwd: Where to run from; the working directory by default.
            setup: The command that builds the job's environment, once per lock-file content.
            out: A folder the job writes, brought back as files.
            binds: Paths on the node to bind read-only.

        Returns:
            int: The job's exit code; 1 when it could not be sent; 255 also when the connection
            was lost.
        """
        cwd = cwd or str(Path.cwd())
        if not command:
            _say("❌ Nothing to run: ragon-admin node run <node> -- <command>")
            return 1
        record = NodePairing.find(name)
        if record is None:
            _say(f"❌ {name} is not a paired node. Pair once with: ragon-admin node add {name}")
            return 1
        top = cls._git(cwd, "rev-parse", "--show-toplevel")
        head = cls._git(cwd, "rev-parse", "HEAD")
        if top.returncode != 0 or head.returncode != 0:
            _say("❌ A job runs in a git repository at a commit, and this directory has none.")
            return 1
        repo, commit = top.stdout.strip(), head.stdout.strip()
        if cls._git(repo, "status", "--porcelain").stdout.strip():
            _say("⚠️  Uncommitted changes are not sent: the job runs at HEAD.")
        request = cls.compose(
            repo, commit, command, memory, time_limit, test, gpu, setup, out, binds
        )
        try:
            url = cls.git_url(record, request["repo"])
        except LookupError as error:
            _say(f"❌ {error}")
            return 1
        _say(
            f"📤 Sending {commit[:10]} to {record['name']} as job {request['id']} "
            f"(memory {request['memory']}, time {request['time']})..."
        )
        pushed = SafeGit.run(
            ["push", "--quiet", url, f"{commit}:refs/jobs/{request['id']}"],
            repo,
            env=cls.git_environment(record),
        )
        if pushed.returncode != 0:
            _say(f"❌ Could not push to the node: {pushed.stderr.strip()[-300:]}")
            return 1
        cls._remember(request["id"], record, repo, request["repo"])
        payload = base64.urlsafe_b64encode(json.dumps(request).encode()).decode()
        submitted = NodePairing.run(record, f"job-submit {payload}", capture=False)
        code = submitted.returncode
        if code == SSH_CONNECTION_LOST:
            lost = cls._without_result(record, request["id"], submitted.stderr)
            if lost is not None:
                return lost
        received = cls._receive(
            record, request["id"], check_out=bool(out), refused=code == SUBMIT_REFUSED
        )
        return code or int(not received)

    @classmethod
    def split_run_arguments(cls, words: list[str]) -> Any:
        """Separate `node run`'s own options from the job's command.

        The input is what follows the node's name: `--memory 16G --test "pytest -q" -- python
        train.py --epochs 3`.

        Args:
            words: Everything after the node's name.

        Returns:
            Any: `(options, command)`: the options (`memory`, `time`, `test`, `gpu`, `setup`,
            `out`, `bind`) and the command's words. With `--`, what follows it is the command verbatim, so the
            command's own options are never read as this one's; without it, the command starts
            at the first word that is not one of these options. An option it does not know, or a
            word before `--`, exits with argparse's error (2) rather than joining the command.
        """
        import argparse

        parser = argparse.ArgumentParser(add_help=False, prog="ragon-admin node run")
        parser.add_argument("--memory", default=None, help="Memory limit for the job")
        parser.add_argument("--time", default=None, help="Time limit for the job")
        parser.add_argument("--test", default=None, help="The test command to run")
        parser.add_argument("--gpu", action="store_true", help="Ask for a GPU")
        parser.add_argument("--setup", default=None, help="The setup command to run first")
        parser.add_argument("--out", default=None, help="Where the job writes its output")
        parser.add_argument(
            "--bind", action="append", default=[], help="A path to bind into the job (repeatable)"
        )
        if COMMAND_SEPARATOR in words:
            at = words.index(COMMAND_SEPARATOR)
            return parser.parse_args(words[:at]), words[at + 1 :]
        options, _command = parser.parse_known_args([])
        index = 0
        own = {
            "--memory": 2,
            "--time": 2,
            "--test": 2,
            "--gpu": 1,
            "--setup": 2,
            "--out": 2,
            "--bind": 2,
        }
        while index < len(words):
            word = words[index].split("=", 1)[0]
            if word not in own:
                break
            index += 1 if OPTION_ASSIGN in words[index] else own[word]
        options, _ = parser.parse_known_args(words[:index])
        if words[index:] and words[index].startswith("-"):
            parser.error(f"unrecognized arguments: {words[index]}")
        return options, words[index:]

    @classmethod
    def jobs(cls, name: str | None = None) -> int:
        """Lists jobs on one paired node, or on all of them.

        Args:
            name: A paired node, or None for every one.

        Returns:
            int: 0, or 1 when the node is not paired.
        """
        if name:
            found = NodePairing.find(name)
            if found is None:
                _say(f"❌ {name} is not a paired node.")
                return 1
            records = [found]
        else:
            records = NodePairing.paired()
        if not records:
            _say("No node is paired (`ragon-admin node add <node>`).")
            return 0
        for record in records:
            sampled = time.time()
            answer = NodePairing.run(record, "job-list")
            if answer.returncode != 0:
                _say(f"{record['name']}: not answering ({answer.stderr.strip()[-100:]})")
                continue
            listed = [
                json.loads(line) for line in answer.stdout.splitlines() if line.startswith("{")
            ]
            cls._note_listed(record["node"], listed, sampled)
            if not listed:
                _say(f"{record['name']}: no jobs")
            for job in listed:
                branch = f"  branch {job['branch']}" if job.get("branch") else ""
                out = f"  {job['out_files']} --out file(s)" if job.get("out_files") else ""
                prune = (
                    f"  (pruned after {job['prune_after'][:16].replace('T', ' ')})"
                    if job.get("prune_after")
                    else ""
                )
                _say(
                    f"{record['name']}  {job['id']}  {job['status']:<9}  {' '.join(job['command'])[:60]}"
                    f"{branch}{out}{prune}"
                )
        return 0

    @classmethod
    def logs(cls, job_id: str) -> int:
        """Shows a job's output again, or continues it if the job is still running."""
        return cls._ask(job_id, f"job-logs {job_id}", capture=False)

    @classmethod
    def cancel(cls, job_id: str) -> int:
        """Stops a running job."""
        return cls._ask(job_id, f"job-cancel {job_id}", capture=False)

    @classmethod
    def fetch(cls, job_id: str) -> int:
        """Bring a job's result back and let the node prune the job.

        The result branch goes into the repository it was sent from and the `--out` files to
        `received_dir`; then the node is told it may prune the job a day later.

        Args:
            job_id: The job's id.

        Returns:
            int: 0 when the complete result arrived.
        """
        sent = cls._sent(job_id)
        record = NodePairing.find(sent["node"], browse=False) if sent else None
        if record is None:
            _say(f"❌ No job {job_id} was sent from this machine to a node that is still paired.")
            return 1
        return int(not cls._receive(record, job_id, check_out=True))

    @classmethod
    def _receive(
        cls, record: dict[str, Any], job_id: str, *, check_out: bool, refused: bool = False
    ) -> bool:
        """Acknowledge a finished job only after every advertised result has arrived."""
        retry = f"Try `ragon-admin node fetch {job_id}`."
        listed, job = cls._listed(record, job_id)
        if job is None or job.get("status") not in FINAL_STATUSES:
            if not (refused and listed and job is None):
                _say(f"⚠️  Could not confirm a finished result for {job_id}. {retry}")
            return False
        branch_ok = not job.get("branch") or cls._fetch_branch(job_id, quiet_when_absent=False)
        expected = job.get(OUT_FILES)
        unknown_out = OUT_FILES not in job
        files_ok = True
        if expected or (unknown_out and check_out):
            files_ok = cls._fetch_out(
                job_id,
                quiet_when_absent=False,
                expected=expected,
                allow_absent=unknown_out,
            )
        if job.get("result_unsaved"):
            _say(f"⚠️  {job.get('note') or 'The job result could not be saved on the node.'}")
            return False
        if not (branch_ok and files_ok):
            _say(f"⚠️  The complete result has not arrived. {retry}")
            return False
        cls._say_when_empty(job_id, job, check_out)
        confirmed = NodePairing.run(record, f"job-fetched {job_id}").returncode == 0
        # The node stamps its shorter keep by its own clock; the next list carries it here.
        if not confirmed:
            _say(f"⚠️  The result arrived, but the node did not confirm receipt. {retry}")
        return confirmed

    # -- pieces ----------------------------------------------------------------------------------

    @classmethod
    def _without_result(
        cls, record: dict[str, Any], job_id: str, not_sent: str | None
    ) -> int | None:
        """Tell a job that itself exited 255 from a submission whose connection was lost.

        Both end ssh with 255, so the node's own list decides.

        Args:
            record: The paired node's record.
            job_id: The job that was submitted.
            not_sent: Why ssh was never started; None or empty when it was.

        Returns:
            int | None: The exit code when there is no result to fetch now: 1 when the job did not
            start, 255 when the connection was lost. None when the job ended with 255.
        """
        if not_sent:
            _say(f"❌ Job {job_id} did not start on {record['name']}: {not_sent}")
            return 1
        listed, job = cls._listed(record, job_id)
        if listed and job is None:
            _say(f"❌ Job {job_id} did not start on {record['name']}: the node does not list it.")
            return 1
        if job is not None and cls._may_have_ended_255(job):
            return None
        # The stream was lost, not the job: it carries on there.
        _say(
            f"⚠️  The connection to {record['name']} ended; the job carries on there. "
            f"`ragon-admin node logs {job_id}` shows it, `node fetch` brings it back."
        )
        return SSH_CONNECTION_LOST

    @staticmethod
    def _may_have_ended_255(job: dict[str, Any]) -> bool:
        """Whether a listed job is over with exit code 255, its command's or its `--test`'s.

        The list has no code for the test: a failed job whose command exited 0 failed there.
        """
        if job.get("status") not in FINAL_STATUSES:
            return False
        code = job.get("exit_code")
        return code == SSH_CONNECTION_LOST or (code == 0 and job["status"] == STATUS_FAILED)

    @classmethod
    def _listed(cls, record: dict[str, Any], job_id: str) -> tuple[bool, dict[str, Any] | None]:
        """Ask a node for its jobs: whether it told its list, and its row for `job_id`."""
        sampled = time.time()
        answer = NodePairing.run(record, "job-list")
        if answer.returncode != 0:
            return False, None
        try:
            rows = [json.loads(line) for line in answer.stdout.splitlines() if line.startswith("{")]
        except ValueError:
            return False, None
        cls._note_listed(record["node"], rows, sampled)
        return True, next((row for row in rows if row.get("id") == job_id), None)

    @staticmethod
    def _say_when_empty(job_id: str, job: dict[str, Any], check_out: bool) -> None:
        """Say that a fetched job left no branch and no files, if the node listed them."""
        if check_out and not (job.get("branch") or job.get(OUT_FILES) or OUT_FILES not in job):
            _say(f"The job {job_id} changed no files.")

    @classmethod
    def _ask(cls, job_id: str, request: str, capture: bool) -> int:
        sent = cls._sent(job_id)
        record = NodePairing.find(sent["node"]) if sent else None
        if record is None:
            _say(f"❌ No job {job_id} was sent from this machine to a node that is still paired.")
            return 1
        return NodePairing.run(record, request, capture=capture).returncode

    @classmethod
    def _fetch_branch(cls, job_id: str, quiet_when_absent: bool) -> bool:
        sent = cls._sent(job_id)
        record = NodePairing.find(sent["node"], browse=False) if sent else None
        if sent is None or record is None:
            if not quiet_when_absent:
                _say(
                    f"❌ No job {job_id} was sent from this machine to a node that is still paired."
                )
            return False
        branch = f"job/{job_id}"
        try:
            url = cls.git_url(record, sent["slug"])
        except LookupError as error:
            if not quiet_when_absent:
                _say(f"❌ {error}")
            return False
        fetched = SafeGit.run(
            ["fetch", "--quiet", url, f"refs/heads/{branch}:refs/heads/{branch}"],
            sent["repo"],
            env=cls.git_environment(record),
        )
        if fetched.returncode != 0:
            if not quiet_when_absent:
                _say(f"No result branch received for {job_id}: {fetched.stderr.strip()[-200:]}")
            return False
        _say(f"📥 The job's changes are on branch {branch} (review: git diff HEAD...{branch}).")
        return True

    @classmethod
    def _fetch_out(
        cls,
        job_id: str,
        quiet_when_absent: bool,
        expected: int | None = None,
        allow_absent: bool = False,
    ) -> bool:
        """Copies the files a job kept under `--out` to `received_dir`, from the node's tar stream."""
        sent = cls._sent(job_id)
        record = NodePairing.find(sent["node"], browse=False) if sent else None
        if sent is None or record is None:
            return False
        target = cls.received_dir(job_id)
        with tempfile.TemporaryFile() as errors:
            try:
                process = subprocess.Popen(
                    NodePairing.ssh_command(record, f"job-out {job_id}"),
                    stdout=subprocess.PIPE,
                    stderr=errors,
                )
            except (OSError, LookupError):
                return False
            assert process.stdout is not None
            with process.stdout as stream:
                count = cls._read_out(stream, target)
            process.wait()
            if allow_absent and process.returncode == 1:
                errors.seek(0)
                if errors.read(128).strip() == NO_OUT_MESSAGE:
                    return True
        if process.returncode != 0 or not count or (expected is not None and count != expected):
            if not quiet_when_absent:
                _say(f"No --out files confirmed for {job_id}.")
            return False
        _say(f"📥 {count} --out file(s) of {job_id} are in {target}")
        return True

    @classmethod
    def _read_out(cls, stream: IO[bytes], target: Path) -> int:
        """Return the number of files extracted, or zero on an incomplete stream."""
        try:
            target.mkdir(parents=True, exist_ok=True)
            root = target.resolve()
            paths: set[Path] = set()

            def received(member: tarfile.TarInfo, destination: str) -> tarfile.TarInfo:
                filtered = tarfile.data_filter(member, destination)
                paths.add(root / filtered.name)
                return filtered

            with NodeReceivedTar.open(fileobj=stream, mode="r|", errorlevel=2) as archive:
                archive.extractall(target, filter=received)
            # A link may precede its target. Count only this transfer's final, contained files.
            return sum(path.is_file() for path in paths if path.resolve().is_relative_to(root))
        except (tarfile.TarError, OSError, EOFError, RuntimeError):
            return 0

    @classmethod
    def _remember(cls, job_id: str, record: dict[str, Any], repo: str, slug: str) -> None:
        cls.sent_dir().mkdir(parents=True, exist_ok=True)
        cls._write_sent(job_id, {"id": job_id, "node": record["node"], "repo": repo, "slug": slug})

    @classmethod
    def _write_sent(cls, job_id: str, sent: dict[str, Any], written: float | None = None) -> None:
        """Replaces a sent job's record whole, so a reader never finds half of one.

        Args:
            job_id: The job's id.
            sent: The record.
            written: The file time to keep, which says when the job was sent; None for now.
        """
        handle, staging = tempfile.mkstemp(prefix=f".{job_id}.", suffix=".tmp", dir=cls.sent_dir())
        try:
            with os.fdopen(handle, "w") as stream:
                stream.write(json.dumps(sent, indent=2) + "\n")
            if written is not None:
                os.utime(staging, (written, written))
            Path(staging).replace(cls.sent_dir() / f"{job_id}.json")
        finally:
            with contextlib.suppress(OSError):
                Path(staging).unlink()

    @classmethod
    def sent_ids(cls) -> list[str]:
        """The jobs sent from this machine that a paired node may still keep, newest first.

        Each node with such a job is asked for its list first: another machine's sends make it
        prune, and a record from an older version carries no word of the node. A job is left out
        only when the node's list no longer has it; a node that does not answer changes nothing.

        Returns:
            list[str]: The ids that `logs`, `cancel` and `fetch` can act on.
        """
        paired = {record["node"]: record for record in NodePairing.paired()}
        nodes = sorted(set(cls._offered(paired).values()))
        if nodes:
            with ThreadPoolExecutor(max_workers=len(nodes)) as pool:
                list(pool.map(cls._refresh, [paired[node] for node in nodes]))
        return list(cls._offered(paired))

    @classmethod
    def _offered(cls, paired: dict[str, dict[str, Any]]) -> dict[str, str]:
        """The ids of the jobs on paired nodes that no list has missed, newest first, with the node."""
        ids = sorted((path.stem for path in cls.sent_dir().glob("*.json")), reverse=True)
        return {
            job_id: sent["node"]
            for job_id in ids
            if (sent := cls._sent(job_id) or {}).get("node") in paired and not sent.get(GONE)
        }

    @classmethod
    def _refresh(cls, record: dict[str, Any]) -> None:
        """Notes a node's job list; a node that does not answer changes nothing."""
        sampled = time.time()
        answer = NodePairing.run(record, "job-list", timeout=PICKER_TIMEOUT_S)
        if answer.returncode != 0:
            return
        with contextlib.suppress(ValueError):
            rows = [json.loads(line) for line in answer.stdout.splitlines() if line.startswith("{")]
            cls._note_listed(record["node"], rows, sampled)

    @classmethod
    def _note_listed(cls, node: str, rows: list[dict[str, Any]], sampled: float) -> None:
        """Keeps what a node's complete `job-list` says about the jobs sent to it.

        Args:
            node: The node's id.
            rows: The list.
            sampled: When the list was asked for; a list older than a record's note says nothing.
        """
        if not cls.sent_dir().is_dir():
            return
        listed = {row.get("id"): row for row in rows}
        # The note only shortens a list: what the user asked for does not fail for it.
        with contextlib.suppress(OSError), cls._sent_lock():
            for path in cls.sent_dir().glob("*.json"):
                sent = cls._sent(path.stem)
                if sent is None or sent.get("node") != node or cls._noted_later(sent, sampled):
                    continue
                cls._note_one(path, sent, listed.get(path.stem), sampled)

    @classmethod
    def _note_one(
        cls, path: Path, sent: dict[str, Any], row: dict[str, Any] | None, sampled: float
    ) -> None:
        """Writes what a list says of one job; a record that cannot be written keeps its note."""
        with contextlib.suppress(OSError):
            written = path.stat().st_mtime
            noted = cls._noted(sent, row, written)
            if noted is not sent:
                cls._write_sent(path.stem, {**noted, SEEN: sampled}, written)

    @classmethod
    @contextlib.contextmanager
    def _sent_lock(cls) -> Iterator[None]:
        """Holds the sent records, so that two commands do not write over each other's note."""
        with cls.sent_dir().with_suffix(".lock").open("a") as handle:
            FileLock.lock(handle)
            try:
                yield
            finally:
                FileLock.unlock(handle)

    @staticmethod
    def _noted_later(sent: dict[str, Any], sampled: float) -> bool:
        """Tells whether a record's note is from a list asked for after `sampled`."""
        seen = sent.get(SEEN)
        # A time ahead of the clock means the clock was set back: it orders nothing.
        return isinstance(seen, float) and sampled < seen <= time.time()

    @staticmethod
    def _noted(sent: dict[str, Any], row: dict[str, Any] | None, written: float) -> dict[str, Any]:
        """A sent record with what one list says of its job; unchanged while it may be on its way."""
        if row is None and time.time() - written <= SUBMIT_GRACE_S:
            return sent
        noted = {key: value for key, value in sent.items() if key != GONE}
        if row is None:
            noted.pop(PRUNE_AFTER, None)
            noted[GONE] = True
        elif row.get(PRUNE_AFTER):
            noted[PRUNE_AFTER] = row[PRUNE_AFTER]
        elif row.get("status") not in FINAL_STATUSES:
            noted.pop(PRUNE_AFTER, None)
        return noted

    @classmethod
    def _sent(cls, job_id: str) -> dict[str, Any] | None:
        if not JOB_ID.fullmatch(job_id or ""):
            return None
        try:
            return json.loads((cls.sent_dir() / f"{job_id}.json").read_text())
        except (OSError, ValueError):
            return None

    @classmethod
    def _git(cls, cwd: str, *arguments: str) -> subprocess.CompletedProcess:
        return SafeGit.run(list(arguments), cwd)
