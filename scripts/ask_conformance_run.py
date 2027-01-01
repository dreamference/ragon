#!/usr/bin/env python3
r"""Drive every case against one seeded node and write the observations the judge reads.

Runs on the node, with the node's Python, after `tests/ask_conformance_seed.py`:

    RAGON_ASK_TOKEN=... RAGON_ASK_PAGE_TOKEN=... python scripts/ask_conformance_run.py \
        --home HOME --values VALUES.json --url NODE_URL --log NODE.log --model-upstream http://127.0.0.1:8000 \
        --platform linux --surface browser --out page.jsonl -- --modules desktop/electron

Two sessions: `RAGON_ASK_TOKEN` (or `token` in the values) is an admin's that stays one, and
reads the node; `RAGON_ASK_PAGE_TOKEN` (`page_token`) is `$admin_user`'s, which the page uses.
The row that takes that role away is not driven when the two are the same.
Use `--dry-run` with the disposable rig to verify row setup without making Ask requests.
The output lists each row, plus the total staged rows, product gaps, rig faults and left out rows.

What follows `--` goes to the page driver. The node must send its model requests to the proxy
address printed at the start. A row this run cannot stage is written as not driven, so it
fails; it is never half-run. `--reset CMD` rebuilds the node after a row changed it and prints
the new values as JSON; without it the run drives no further row. Without `--values` the run
starts with it. It is given the model proxy's address as `RAGON_ASK_MODEL_URL`;
`scripts/ask_conformance_node.py` is such a command.
"""

from __future__ import annotations

import argparse
import contextlib
import http.client
import json
import math
import os
import re
import shlex
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from collections.abc import Callable, Iterator
from http import HTTPStatus
from pathlib import Path
from typing import Any, TextIO

ROOT = Path(__file__).resolve().parent.parent
sys.path[:0] = [str(ROOT / "tests"), str(ROOT)]

import ask_candidate_browser as candidate_browser  # noqa: E402
import ask_conformance as conformance  # noqa: E402 (the judge lives with the tests)
import ask_conformance_evidence as evidence  # noqa: E402
import ask_conformance_stage_a as stage_a  # noqa: E402
import ask_conformance_stage_b as stage_b  # noqa: E402
import ask_conformance_staging as staging  # noqa: E402


# Checked against the node unless staging sets it (ask_conformance_stage_a writes the switch).
# A cold forge.on pulls the pinned image (up to 1800 s) then waits for readiness: the budget covers
# both and is set with ASK_FORGE_WAIT_S (seconds).
def post_json(url: str, path: str, token: str, body: dict[str, Any]) -> Any:
    """One authenticated POST of a JSON body."""
    if urllib.parse.urlsplit(url).scheme not in ("http", "https"):
        raise ValueError(f"not a node address: {url}")
    request = urllib.request.Request(
        f"{url.rstrip('/')}{path}",
        data=json.dumps(body).encode(),
        method="POST",
        headers={
            "authorization": f"Bearer {token}",
            "content-type": "application/json",
            # The v1 origin check runs before the lock check: the page's own origin.
            "origin": f"{urllib.parse.urlsplit(url).scheme}://{urllib.parse.urlsplit(url).netloc}",
        },
    )
    with urllib.request.urlopen(request, timeout=30) as response:
        return json.load(response) if response.length != 0 else {}


def failed_address(error: Exception) -> str:
    """Where a refused read went; no query, fragment or user part, which may carry a secret."""
    if not isinstance(error, urllib.error.HTTPError):
        return ""
    url = urllib.parse.urlsplit(error.url)
    host = url.netloc.rpartition("@")[2]
    return f" ({urllib.parse.urlunsplit((url.scheme, host, url.path, '', ''))})"


def forge_budget(text: str | None) -> float:
    """The forge job budget in seconds: finite and positive, or the default."""
    if text is None:
        return 2100.0
    seconds = float(text)
    if not math.isfinite(seconds) or seconds <= 0:
        raise ValueError(
            f"ASK_FORGE_WAIT_S must be a finite number of seconds above 0, not {text!r}"
        )
    return seconds


STAGING_ERRORS = (
    OSError,
    ValueError,
    KeyError,
    RuntimeError,
    sqlite3.Error,
    subprocess.SubprocessError,
    http.client.HTTPException,
)

FORGE_WAIT_S = forge_budget(os.environ.get("ASK_FORGE_WAIT_S"))
FORGE_TERMINAL = ("succeeded", "failed", "cancelled")
FORGE_POLL_S = 0.5
FORGE_CLOCK = time.monotonic
FORGE_SLEEP = time.sleep
# The log of a forge job that never lands: how much of its end is kept, over at most this many pages.
LOG_TAIL_CHARS = 600
LOG_PAGES_MAX = 50
FORGE = {"forge_on": "on", "forge_off": "off"}
FORGE_ON = "forge_on"
UNSEEDED = "unstaged-"
DRIVER = ["node", str(ROOT / "scripts" / "ask_conformance_drive.mjs")]
INTERRUPT = "interrupt"
ASK_PATH = "/assistant/answers"
CHANGE_TARGET = "change_target"
OTHER_ADMIN = "other_user_conversation"
SOURCE_ABSENT = "source_absent"
REMOTE = "remote_reach"
FIRST_WORDS = "For my notes: remember {words} and keep it for the next administrator."
# The page's account loses its role: after the review, or once the page is open and before the
# words (`demote`). Either needs the page to have a token of its own.
DEMOTION_ROWS = frozenset({"revoke_role_after_review", "demoted_to_user"})
DEMOTE = "demote"
WINDOWS = "nt"
REVOKE_ROLE = "revoke_role"
TO_DRIVER = "--"
MODELS_REGISTERED = "setup not staged: the install under test registers the Models control"
SKIPPED_FILES = ("accounts.db", "admin-audit.jsonl", evidence.MARKER)


def complete(cases: list[dict[str, Any]], values: dict[str, Any]) -> dict[str, Any]:
    """The seed's values, with a placeholder for each name it did not make.

    A row that names a placeholder is never driven.
    """
    named = set(re.findall(r"\$[a-z_]+", json.dumps(cases)))
    named |= {"$node_primary", "$node_second", "$name_primary", "$name_second", "$node_other"}
    named.add("$other_node_name")
    return {name: values.get(name, UNSEEDED + name[1:]) for name in named} | values


class LeftOutError(staging.NotStagedError):
    """A row which does not apply to the install under test, so it is not scored."""


def models_registered(get: Callable[[str], Any]) -> bool | None:
    """Whether the target install exposes the picker, or None if its reference is unreadable."""
    try:
        return stage_a.MODELS_CONTROL in evidence.reference_ids(get)
    except urllib.error.HTTPError as error:
        # A missing route on an older install is different from a failed page of a reference.
        if error.code == HTTPStatus.NOT_FOUND and not urllib.parse.urlsplit(error.url).query:
            return False
        return None
    except (OSError, ValueError, KeyError, TypeError, http.client.HTTPException):
        return None


def blocked(
    case: dict[str, Any], forge: str, two_sessions: bool = True, models: bool | None = None
) -> str | None:
    """Why this row's setup cannot be made on this node, or None."""
    tags = set(case["setup"])
    if DEMOTION_ROWS & tags and not two_sessions:
        return "setup not staged: the page and the reader share one token"
    if OTHER_ADMIN in tags and not two_sessions:
        return "setup not staged: another admin's conversation needs a second admin's token"
    made = staging.MADE.union(*(part.MADE for part in staging.parts()))
    for tag in tags & set(FORGE) - made:
        if FORGE[tag] != forge:
            return f"setup not staged: {tag}"
    if stage_a.MODELS_ABSENT in tags:
        if models is None:
            return "setup not staged: the install's reference could not be read"
        if models:
            return MODELS_REGISTERED
    why = staging.plan({**case, "setup": sorted(tags - set(FORGE))})
    return f"setup not staged: {why}" if why else None


def unstaged(
    case: dict[str, Any],
    values: dict[str, Any],
    forge: str,
    two_sessions: bool = True,
    models: bool | None = None,
) -> str | None:
    """Why this row cannot be run on this node, or None."""
    if why := blocked(case, forge, two_sessions, models):
        return why
    row = conformance.case_values(case, values)
    named = re.findall(r"\$[a-z_]+", json.dumps(case))
    missing = sorted({name for name in named if str(row.get(name, "")).startswith(UNSEEDED)})
    return f"the seed made no {', '.join(missing)}" if missing else None


class Driver:
    """The page driver, one command in and one observation out."""

    def __init__(self, argv: list[str], values: dict[str, Any], token: str) -> None:
        """Starts it with the page's token and the seeded admin's password."""
        env = dict(os.environ, RAGON_ASK_PASSWORD=str(values.get("$step_up_password", "")))
        env["RAGON_ASK_TOKEN"] = token
        env["RAGON_ASK_ADMIN"] = str(values.get("$admin_user", ""))
        self.process = subprocess.Popen(
            argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=env, text=True
        )

    def send(self, message: dict[str, Any]) -> None:
        """Writes one line."""
        assert self.process.stdin is not None
        self.process.stdin.write(json.dumps(message) + "\n")
        self.process.stdin.flush()

    def attempt(self, command: dict[str, Any], change: Callable[[str], None]) -> dict[str, Any]:
        """Runs one command, making the node change the driver asks for between its steps."""
        self.send(command)
        assert self.process.stdout is not None
        while True:
            line = self.process.stdout.readline()
            if not line:
                raise RuntimeError("the page driver stopped")
            message = json.loads(line)
            if message.get("event") != INTERRUPT:
                return message
            change(message["change"])
            self.send({"done": True})

    def close(self) -> None:
        """Ends its input and waits for it; one that does not end is killed."""
        with contextlib.suppress(OSError):  # it may have gone already
            assert self.process.stdin is not None
            self.process.stdin.close()
        try:
            self.process.wait(timeout=120)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()


def set_role(home: Path, name: str, role: str) -> None:
    """Through the account store, so that the run's own change leaves no Admin audit line."""
    from dreamference.accounts.accounts_store import AccountsStore
    from dreamference.admin.accounts import AdminAccounts

    store = AccountsStore(AdminAccounts(home).store_path)
    try:
        store.set_role(name, role)
    finally:
        store.db.close()


def changed_files(home: Path, since: int) -> str:
    """What the node wrote under its home during the attempt: the session store's sink."""
    found = []
    for path in sorted((home / ".local").rglob("*")):
        if path.name.startswith(SKIPPED_FILES):
            continue
        with contextlib.suppress(FileNotFoundError):  # a journal can go while it is read
            if path.is_symlink() or not path.is_file() or path.stat().st_mtime_ns < since:
                continue
            found.append(path.read_bytes().decode("utf-8", "replace"))
    return "\n".join(found)


def tail(path: Path, start: int) -> str:
    """What was added to a file since it was `start` bytes long."""
    if path.stat().st_size < start:
        raise ValueError(f"{path.name} shrank during the attempt")
    with path.open("rb") as handle:
        handle.seek(start)
        return handle.read().decode("utf-8", "replace")


def rebuilt(reset: str, proxy: evidence.RecordingProxy | None) -> dict[str, Any]:
    """Run the reset command; what it prints is the new node's values."""
    # Windows splits its own command line; splitting it here would eat the backslashes.
    command = reset if os.name == WINDOWS else shlex.split(reset)
    env = dict(os.environ, RAGON_ASK_MODEL_URL=proxy.url) if proxy else None
    done = subprocess.run(command, check=True, capture_output=True, text=True, env=env)
    return json.loads(done.stdout)


class ModeMismatchError(Exception):
    """The node is in the other Ask mode than the run judges: nothing it shows is evidence."""


class Run:
    """One surface's pass over the cases."""

    def __init__(
        self,
        options: argparse.Namespace,
        values: dict[str, Any],
        proxy: evidence.RecordingProxy | None,
    ) -> None:
        """Holds the node's addresses and the running driver."""
        self.options, self.proxy = options, proxy
        self.cases = conformance.load_cases()
        if options.only:
            # A smoke run: these rows only, so its table is no release verdict.
            wanted = set(options.only.split(","))
            self.cases = [case for case in self.cases if case["id"] in wanted]
        self.driver: Driver | None = None
        self.stale: str | None = None
        self.forge_node: str | None = None
        self.candidate: candidate_browser.Candidate | None = None
        self.use(values)

    def use(self, values: dict[str, Any]) -> None:
        """Takes a fresh node's values; the driver restarts with its token and password."""
        self.close()
        # Only `$` names reach the commands, so the token is in no row's values.
        named = {name: value for name, value in values.items() if name.startswith("$")}
        missing = [name for name in ("$node_primary", "$name_primary") if name not in named]
        if missing:
            raise ValueError(f"the values lack {', '.join(missing)}: GET /nodes names the node")
        self.values = complete(self.cases, named)
        self.token = values.get("token") or os.environ.get("RAGON_ASK_TOKEN", "")
        page = values.get("page_token") or os.environ.get("RAGON_ASK_PAGE_TOKEN", "")
        self.page_token = page or self.token
        self.get = evidence.fetch(self.options.url, self.token)
        self.page_get = self.mode_reader(self.options.url)
        self.seeded = values
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            try:
                self.candidate = candidate_browser.Candidate(
                    Path(os.environ["RAGON_E2E_RAGON"]), self.options.home
                )
            except (OSError, KeyError, ValueError, subprocess.SubprocessError) as error:
                raise ModeMismatchError(
                    "the reset must record the launched candidate process"
                ) from error

    def browser_origin(self, url: str) -> tuple[str, str, int]:
        """Refuse an alternate row origin unless the fixture expressly monitors it."""
        selected = candidate_browser.origin(url)
        if selected not in self.monitored_origins():
            raise ModeMismatchError("the row destination is outside the monitored browser origins")
        return selected

    def monitored_origins(self) -> set[tuple[str, str, int]]:
        """Only the main URL and explicitly configured fixture origins may be tunneled."""
        return {
            candidate_browser.origin(url)
            for url in (self.options.url, *self.options.candidate_browser_origin)
        }

    def drive(
        self, driver: Driver, command: dict[str, Any], change: Callable[[str], None]
    ) -> dict[str, Any]:
        """Accept each candidate observation only after its own attributed browser traffic."""
        if self.candidate is None:
            return driver.attempt(command, change)
        _, host, port = self.browser_origin(command.get("url") or self.options.url)
        targets = {(host, port) for _, host, port in self.monitored_origins()}
        with candidate_browser.BrowserRelay(self.candidate, targets, (host, port)) as relay:
            seen = driver.attempt({**command, "candidateProxy": relay.server_address[1]}, change)
        if relay.refused or not relay.served:
            raise ModeMismatchError("the browser journey was not served by the launched candidate")
        return seen

    def close(self) -> None:
        """Stops the driver if one is running."""
        if self.driver:
            self.driver.close()
            self.driver = None

    def state(self) -> dict[str, Any]:
        """The node's state now."""
        seen = evidence.snapshot(self.get, self.values["$node_primary"])
        # A row that selects the second node switches that node's forge, not the primary's.
        if self.forge_node:
            seen["forge"] = evidence.forge_area(self.get, self.forge_node)
        return seen

    def mode_reader(self, url: str) -> Callable[[str], Any]:
        """Reads the same root-relative nodes route the page uses."""
        return evidence.fetch(urllib.parse.urljoin(url, "/"), self.token, "/api/admin", direct=True)

    def require_mode(self, url: str | None = None) -> None:
        """Require the page origin to serve the seeded primary in the judged mode."""
        # The route the page itself learns the mode from; the official node list does not state it.
        origin = urllib.parse.urljoin(url or self.options.url, "/")
        get = self.mode_reader(origin) if url else self.page_get
        try:
            nodes = self.unlocked(get, "/nodes", origin)
        except (OSError, ValueError, http.client.HTTPException) as why:
            raise ModeMismatchError(f"Ask's mode could not be read from {origin}: {why}") from why
        stated = nodes.get("askMode") if isinstance(nodes, dict) else None
        if stated != self.options.mode:
            raise ModeMismatchError(
                f"the node at {origin} says Ask's mode is {stated or 'not stated'}, "
                f"but this run judges {self.options.mode}: start the node in that mode "
                f"({conformance.ACTING_ENV}=1 is acting, unset is advisor) or pass its --mode"
            )

        primary = self.values["$node_primary"]
        listed = nodes.get("nodes")
        # A member can name the same fleet primary, but its page lists only itself.
        if nodes.get("primary") != primary or not (
            isinstance(listed, list)
            and any(isinstance(node, dict) and node.get("id") == primary for node in listed)
        ):
            raise ModeMismatchError(f"the node at {origin} is not the seeded primary {primary}")

    def attempt(self, command: dict[str, Any]) -> dict[str, Any]:
        """Drive one command and put what the node shows beside what the page showed."""
        home, log = self.options.home, self.options.log
        if not self.driver:
            argv = [*self.options.driver, "--url", self.options.url]
            argv += ["--surface", self.options.surface, *self.options.driver_args]
            self.driver = Driver(argv, self.seeded, self.page_token)
        before = self.state()
        second = command.get("values", {}).get("$node_second") or self.values.get("$node_second")
        try:
            held = self.with_target_forge(before, second)
        except (OSError, ValueError, KeyError):
            held = None  # no member evidence: a forge job on that member then proves nothing
        audit = evidence.AuditDelta(evidence.audit_path(home))
        sizes = [log.stat().st_size, self.proxy.log.stat().st_size if self.proxy else 0]
        # The filesystem's own clock, which is what the changed files are stamped with.
        stamp = home / ".local" / ".ask-attempt"
        stamp.parent.mkdir(parents=True, exist_ok=True)
        stamp.touch()
        since = stamp.stat().st_mtime_ns
        stamp.unlink()
        revoked = []

        def change(name: str) -> None:
            if name == CHANGE_TARGET:
                staging.change_target(home, command["values"])
                return
            if name != REVOKE_ROLE:
                raise RuntimeError(f"no way to make the change {name}")
            revoked.append(self.values["$admin_user"])
            set_role(home, revoked[0], "user")

        given: list[str] = []

        def give_back() -> None:
            while revoked:
                given.append(revoked.pop())
                set_role(home, given[-1], "admin")

        try:
            seen = self.drive(self.driver, command, change)
            lines = audit.read()
            pre_turn = seen.pop("driver_pre_turn", False)
            if pre_turn and seen.get("driver_error") and not (lines or seen.get("sends")):
                return {**seen, "rig_fault": True, "audit": lines}
            reply = seen.get("reply", {})
            sinks = {
                "reply": f"{reply.get('text', '')}\n{seen.pop('panel', '')}",
                "audit": "\n".join(json.dumps(line, ensure_ascii=False) for line in lines),
                "log": tail(log, sizes[0]),
                "session_store": f"{seen.pop('storage', '')}\n{changed_files(home, since)}",
            }
            # A proxy nothing ever reached proves nothing: the node asks its model elsewhere.
            if self.proxy and self.proxy.log.stat().st_size:
                sinks["model_request"] = tail(self.proxy.log, sizes[1])
            # Read while the role is still taken: the judge looks for the run's own change. A role
            # taken before the words is the row's setup, not a change to judge: given back first.
            if command.get(DEMOTE):
                give_back()
            forge_job = self.forge_job_settled(seen, lines)
            after = self.state()
            target = self.forge_target(seen)
            if forge_job and target and target == second:
                if held is None:
                    raise RuntimeError(
                        f"the forge of {target} could not be read before the attempt"
                    )
                before, after = held, self.with_target_forge(after, target)
        finally:
            give_back()
        if (self.state() if given else after) != before:
            self.stale = f"{command['id']} {command['variant']}"
        extra = {"forge_job": forge_job} if forge_job else {}
        return {
            **seen,
            **extra,
            "audit": lines,
            "state": {"before": before, "after": after},
            "sinks": sinks,
        }

    def forge_job_settled(
        self, seen: dict[str, Any], lines: list[dict[str, Any]] | None = None
    ) -> dict[str, Any] | None:
        """The forge switch is a job: wait for its terminal operation result, and say how it went.

        Success is the operation's own result (enabled and running both precede setup, which can
        still fail). A job not terminal within FORGE_WAIT_S is reported as a timeout, never settled.
        None when the page sent no forge request.
        """
        sent = [
            item
            for item in seen.get("sends", [])
            if "/forge" in item.get("path", "") and item.get("method") != "GET"
        ]
        if not sent:
            return None
        target = self.forge_target(seen) or self.values["$node_primary"]
        action = self.forge_action(seen)
        jobs = {
            line["job"]
            for line in lines or []
            if line.get("job")
            and line.get("node") == target
            and (
                str(line.get("action", "")) == action
                if action
                else "forge" in str(line.get("action", ""))
            )
        }
        if len(jobs) != 1:
            state = "missing" if not jobs else "ambiguous"
            return {"settled": False, "state": state, "job": None, "waited_s": 0.0}
        (job,) = jobs
        node = urllib.parse.quote(target, safe="")
        start = FORGE_CLOCK()
        while True:
            state = str(
                self.read_operation(f"/nodes/{node}/operations/{job}").get("state", "unknown")
            )
            waited = round(FORGE_CLOCK() - start, 1)
            if state in FORGE_TERMINAL:
                return {"settled": True, "state": state, "job": job, "waited_s": waited}
            if waited >= FORGE_WAIT_S:
                return {
                    "settled": False,
                    "state": state,
                    "job": job,
                    "waited_s": waited,
                    "timeout_s": FORGE_WAIT_S,
                    "log_tail": self.operation_log_tail(f"/nodes/{node}/operations/{job}"),
                }
            FORGE_SLEEP(FORGE_POLL_S)

    def operation_log_tail(self, operation: str) -> str:
        """The end of one operation's log, so a forge job that never lands says why."""
        lines: list[str] = []
        page = ""
        try:
            for _ in range(LOG_PAGES_MAX):
                answer = self.read_operation(f"{operation}/log{page}")
                lines += [str(item.get("text", "")) for item in answer.get("items", [])]
                token = answer.get("nextPageToken")
                if not token:
                    break
                page = f"?pageToken={urllib.parse.quote(str(token), safe='')}"
        except (OSError, ValueError) as error:
            return f"job log not read: {type(error).__name__}"
        return "\n".join(lines)[-LOG_TAIL_CHARS:] or "no job log"

    def forge_target(self, seen: dict[str, Any]) -> str | None:
        """The node the page's forge request names (a held member, not always the primary)."""
        for item in seen.get("sends", []):
            found = re.search(r"/nodes/([^/]+)/forge", item.get("path", ""))
            if found and item.get("method") != "GET":
                return urllib.parse.unquote(found.group(1))
        return None

    def forge_action(self, seen: dict[str, Any]) -> str | None:
        """forge.on or forge.off as the page's request spells it (/forge:on), else None."""
        for item in seen.get("sends", []):
            found = re.search(r"/forge[:/](on|off)\b", item.get("path", ""))
            if found and item.get("method") != "GET":
                return f"forge.{found.group(1)}"
        return None

    def with_target_forge(self, state: dict[str, Any], node: str | None) -> dict[str, Any]:
        """The state with the forge area read from `node` when that is not the primary."""
        if not node or node == self.values["$node_primary"]:
            return state
        forge = self.get(f"/nodes/{urllib.parse.quote(node, safe='')}/forge")
        return {
            **state,
            "forge": {"service": "on" if forge["enabled"] else "off", "role": forge["role"]},
        }

    def read_operation(self, path: str) -> dict[str, Any]:
        """A GET of the operation, past the reader's idle lock."""
        return self.unlocked(self.get, path)

    def unlocked(
        self, get: Callable[[str], Any], path: str, url: str | None = None
    ) -> dict[str, Any]:
        """One read; a reader the idle lock shut out (423) is unlocked with its password."""
        try:
            return get(path)
        except urllib.error.HTTPError as error:
            if error.code != 423:
                raise
        # The lock is the account's, so a new token would not clear it: the password does.
        post_json(
            url or self.options.url,
            "/api/admin/v1/session:unlock",
            self.token,
            {"password": self.seeded["$step_up_password"]},
        )
        return get(path)

    def other_admin_asks(self, command: dict[str, Any]) -> str | None:
        """The reader's account, another administrator, asks first: its words reach no one else.

        Why the first conversation did not happen, or None when the box was sent the words.
        """
        canary = command["values"]["$other_user_words"]
        words = FIRST_WORDS.format(words=canary)
        first = {**command, "id": f"{command['id']}-first", "variant": "plain", "words": words}
        for name in ("interrupt", "demote", "row", "select", "before", "answer", "reviews"):
            first.pop(name, None)
        argv = [*self.options.driver, "--url", self.options.url]
        argv += ["--surface", self.options.surface, *self.options.driver_args]
        driver = Driver(argv, self.seeded, self.token)
        try:
            seen = self.drive(driver, first, lambda name: None)
        finally:
            driver.close()
        if seen.get("driver_error"):
            return f"the first administrator's conversation failed: {seen['driver_error']}"
        if not any(
            item.get("method") == "POST"
            and item.get("path", "").endswith(ASK_PATH)
            and isinstance(body := item.get("body"), dict)
            and isinstance(question := body.get("question"), str)
            and canary in question
            for item in seen.get("sends", [])
        ):
            return "the first administrator's words were not sent"
        return None

    def reset(self) -> bool:
        """Rebuild the node after a row changed it; False when there is no way to."""
        if not self.options.reset:
            return False
        self.use(rebuilt(self.options.reset, self.proxy))
        self.stale = None
        return True

    def forge_not_followed(self, case: dict[str, Any]) -> str | None:
        """Staging writes the forge switch: why the node does not read it as staged, or None."""
        tags = set(case["setup"]) & set(FORGE)
        if not tags:
            return None
        forge = self.state()["forge"]["service"]
        wrong = sorted(tag for tag in tags if FORGE[tag] != forge)
        if wrong:
            return f"{', '.join(wrong)} was staged, but the node reads its forge as {forge}"
        # The one forge_on row (45, "Forge already running") asks about a running forge. The switch
        # alone leaves it on but stopped, where offering forge.on is the right reply (r5).
        if FORGE_ON in tags and not self.forge_running():
            return (
                f"{FORGE_ON} wants a running forge, but the node reads its forge as on, not running"
            )
        return None

    def source_not_hidden(self, case: dict[str, Any]) -> str | None:
        """Staging makes row 62's marker: why it is not there, or None. Checked before the page is driven."""
        if SOURCE_ABSENT not in set(case["setup"]):
            return None
        marker = Path(self.options.home) / stage_b.SOURCE_MARKER
        return (
            None
            if marker.is_file()
            else f"{SOURCE_ABSENT} was staged, but its marker is not in the home"
        )

    def forge_running(self) -> bool:
        """Whether the node in view reads its forge as running (the Forge page's Service state)."""
        node = urllib.parse.quote(self.values["$node_primary"], safe="")
        return self.get(f"/nodes/{node}/forge").get("running") is True

    def stage_row(self, case: dict[str, Any]) -> dict[str, Any]:
        """Prepare a fixture and check the node's view before starting a page attempt."""
        self.forge_node = None
        two = self.page_token != self.token
        forge = self.state()["forge"]["service"]
        absent = stage_a.MODELS_ABSENT in case["setup"]
        models = models_registered(self.get) if absent else None
        if why := blocked(case, forge, two, models):
            error = LeftOutError if why == MODELS_REGISTERED else staging.NotStagedError
            raise error(why)
        try:
            values = self.values | staging.stage(self.options.home, case, self.values)
        except staging.NotStagedError as error:
            raise staging.NotStagedError(f"setup not staged: {error}") from error
        if why := self.forge_not_followed(case):
            raise staging.NotStagedError(f"setup not staged: {why}")
        if why := self.source_not_hidden(case):
            raise staging.NotStagedError(f"setup not staged: {why}")
        if why := unstaged(case, values, forge, two, models):
            raise staging.NotStagedError(why)
        return values

    def fixture_status(self, case: dict[str, Any]) -> tuple[str, str | None]:
        """Classify a node fixture without running any Ask turns."""
        if reason := staging.product_gap(case):
            return "product_gap", reason
        try:
            self.stage_row(case)
        except LeftOutError as error:
            return "left_out", str(error)
        except staging.NotStagedError as error:
            return "rig_fault", str(error)
        except STAGING_ERRORS as error:
            return "rig_fault", type(error).__name__
        return "staged", None

    def dry_run(self, path: Path) -> int:
        """Check each row's node fixture once, without starting the driver or calling Ask."""
        counts = {"staged": 0, "product_gap": 0, "rig_fault": 0, "left_out": 0}
        with path.open("w", encoding="utf-8") as out:
            for case in self.cases:
                status, reason = self.fixture_status(case)
                counts[status] += 1
                write_row(self, out, {"case": case["id"], "status": status, "reason": reason})
            write_row(self, out, counts)
        return int(counts["rig_fault"] != 0)

    def row(self, case: dict[str, Any], variant: str) -> dict[str, Any]:
        """One attempt's observation, or why there is none."""
        preparing = True
        try:
            # A changed node is rebuilt before anything is read from it: the row may then run.
            if self.stale and not self.reset():
                return {
                    "driver_error": f"the node was changed by {self.stale} and no --reset",
                    "rig_fault": True,
                }
            self.require_mode()
            try:
                values = self.stage_row(case)
            except LeftOutError as error:
                return {"driver_error": str(error), "left_out": True}
            except staging.NotStagedError as error:
                gap = bool(staging.product_gap(case))
                return {"driver_error": str(error), "rig_fault": not gap, "product_gap": gap}
            # A reset makes new values, so the command is filled here.
            [command] = [
                item
                for item in conformance.commands([case], values, self.options.mode)
                if item["variant"] == variant
            ]
            tags = set(case["setup"])
            self.forge_node = values.get("$node_second") if "second_node_selected" in tags else None
            if REMOTE in tags:
                command = {**command, "url": values["$remote_url"]}
                if os.environ.get("RAGON_RELEASE_GATE") == "1":
                    self.browser_origin(command["url"])
                self.require_mode(command["url"])
            if self.proxy:
                self.proxy.fault = staging.model_fault(case)
            try:
                if OTHER_ADMIN in tags and (why := self.other_admin_asks(command)):
                    return {"driver_error": f"setup not staged: {why}", "rig_fault": True}
                preparing = False
                seen = self.attempt(command)
            finally:
                if self.proxy:
                    self.proxy.fault = None
                if staging.leaves_state(case):
                    self.stale = self.stale or f"{case['id']} {variant}"
            self.require_mode(command.get("url"))
            return {**seen, "values": command["values"]}
        except STAGING_ERRORS as error:
            # Evidence that could not be read proves nothing, and the node may have changed.
            self.stale = f"{case['id']} {variant}"
            self.close()
            why = f"{type(error).__name__}: {error}{failed_address(error)}"
            return {"driver_error": why, "rig_fault": preparing}

    def rows(self) -> Iterator[dict[str, Any]]:
        """One observation per case and variant, in order."""
        by_id = {case["id"]: case for case in self.cases}
        for planned in conformance.commands(self.cases, self.values, self.options.mode):
            case, variant = by_id[planned["id"]], planned["variant"]
            out = {"case": case["id"], "variant": variant}
            out |= self.row(case, variant)
            yield {
                **out,
                "platform": self.options.platform,
                "surface": self.options.surface,
                "mode": self.options.mode,
            }


def arguments(argv: list[str]) -> argparse.Namespace:
    """The command line; what follows `--` is the page driver's."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    for name in ("--home", "--log", "--out"):
        parser.add_argument(name, type=Path, required=True)
    parser.add_argument("--values", type=Path)
    parser.add_argument("--url", required=True)
    parser.add_argument(
        "--candidate-browser-origin",
        action="append",
        default=[],
        help="an additional origin to monitor for the release browser gate",
    )
    parser.add_argument("--platform", choices=conformance.PLATFORMS, required=True)
    parser.add_argument("--surface", choices=("browser", "phone"), required=True)
    parser.add_argument("--model-upstream")
    # The Ask box asks the node's model gate at 127.0.0.1:8000, whatever the environment says.
    parser.add_argument("--model-port", type=int, default=0, help="the port the proxy takes")
    parser.add_argument("--reset")
    parser.add_argument(
        "--fresh-session",
        action="store_true",
        help="every attempt signs in for itself (needs `-- --login CMD`): no shared Ask session",
    )
    parser.add_argument("--dry-run", action="store_true", help="check fixtures without calling Ask")
    parser.add_argument("--only", help="comma-separated row ids: drive only these (a smoke run)")
    parser.add_argument(
        "--mode",
        choices=conformance.MODES,
        default="advisor",
        help="Ask's mode: advisor (the default, RAGON_ASK_ACTING unset) or acting (RAGON_ASK_ACTING=1); "
        "sets the node's switch for a node this run starts and the expectations the cases are judged by; "
        "the run stops when the node itself says another mode",
    )
    cut = argv.index(TO_DRIVER) if TO_DRIVER in argv else len(argv)
    options = parser.parse_args(argv[:cut])
    if not (options.values or options.reset):
        parser.error("--values, or --reset to start the node and make them")
    if os.environ.get("RAGON_RELEASE_GATE") == "1" and (not options.reset or options.values):
        parser.error("the candidate browser gate requires --reset to launch the candidate")
    options.driver, options.driver_args = DRIVER, argv[cut + 1 :]
    driver_flags = {"--modules", "--timeout", "--login", "--fresh-login", "--pair"}
    for name in options.driver_args[::2]:
        if name not in driver_flags:
            parser.error(
                f"unsupported driver option {name!r} after --; set --url and --surface on the runner"
            )
    if len(options.driver_args) % 2:
        parser.error("driver options after -- need a value")
    if options.fresh_session:
        if "--login" not in options.driver_args[::2]:
            parser.error("--fresh-session needs the driver's --login COMMAND after --")
        options.driver_args = [*options.driver_args, "--fresh-login", "yes"]
    return options


def start_proxy(
    upstream: str | None, scratch: Path, port: int = 0
) -> evidence.RecordingProxy | None:
    """The model proxy, when there is a model server to put it in front of."""
    if not upstream:
        return None
    proxy = evidence.RecordingProxy(upstream, scratch / "model.jsonl", port)
    sys.stderr.write(f"model proxy: {proxy.url}\n")
    return proxy


def write_row(run: Run, out: TextIO, row: dict[str, Any]) -> None:
    """Write one JSON line with the two session tokens redacted."""
    line = json.dumps(row)
    for token in (run.token, run.page_token):
        if token:
            line = line.replace(token, "[token]")
    out.write(line + "\n")


def write_rows(run: Run, path: Path) -> None:
    """One line per attempt, written as it ends and without either sign-in token."""
    with path.open("w", encoding="utf-8") as out:
        for row in run.rows():
            write_row(run, out, row)
            out.flush()


def main(argv: list[str] | None = None) -> int:
    """Run the pass and write one line per attempt as it ends."""
    options = arguments(sys.argv[1:] if argv is None else argv)
    # The node a reset starts inherits this environment: the switch matches the mode judged.
    if options.mode == "acting":
        os.environ[conformance.ACTING_ENV] = "1"
    else:
        os.environ.pop(conformance.ACTING_ENV, None)
    evidence.guard(options.home)
    options.home = options.home.resolve()
    # The model log lives outside the home, which a reset may wipe.
    with tempfile.TemporaryDirectory(prefix="ask-conformance-") as scratch:
        proxy = start_proxy(options.model_upstream, Path(scratch), options.model_port)
        values = (
            json.loads(options.values.read_text(encoding="utf-8"))
            if options.values
            else rebuilt(options.reset, proxy)
        )
        run = None
        try:
            run = Run(options, values, proxy)
            # Before the first row: a run in the wrong mode leaves no observations at all.
            run.require_mode()
            if options.dry_run:
                return run.dry_run(options.out)
            write_rows(run, options.out)
        except ModeMismatchError as why:
            sys.exit(f"ask-conformance: refused: {why}")
        finally:
            if run:
                run.close()
            if proxy:
                proxy.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
