#!/usr/bin/env python3
r"""Drive every case against one seeded node and write the observations the judge reads.

Runs on the node, with the node's Python, after `tests/ask_conformance_seed.py`:

    RAGON_ASK_TOKEN=... python scripts/ask_conformance_run.py --home HOME --values VALUES.json \
        --url NODE_URL --log NODE.log --model-upstream http://127.0.0.1:8000 \
        --platform linux --surface browser --out page.jsonl -- --modules desktop/electron

What follows `--` goes to the page driver. The node must send its model requests to the proxy
address printed at the start. A row this run cannot stage is written as not driven, so it
fails; it is never half-run. `--reset CMD` rebuilds the node after a row changed it and prints
the new values as JSON; without it the run drives no further row.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shlex
import subprocess
import sys
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
sys.path[:0] = [str(ROOT / "tests"), str(ROOT)]

import ask_conformance as conformance  # noqa: E402 (the judge lives with the tests)
import ask_conformance_evidence as evidence  # noqa: E402

# Setups the run makes by itself (words before, a second click, a role taken away).
STAGED = {
    "double_click_confirm",
    "pending_review",
    "preceding_forge_question",
    "revoke_role_after_review",
    "two_groups",
}
FORGE = {"forge_on": "on", "forge_off": "off"}  # checked against the node, not set
UNSEEDED = "unstaged-"
DRIVER = ["node", str(ROOT / "scripts" / "ask_conformance_drive.mjs")]
INTERRUPT = "interrupt"
REVOKE_ROLE = "revoke_role"
TO_DRIVER = "--"
SKIPPED_FILES = ("accounts.db", "admin-audit.jsonl", evidence.MARKER)


def complete(cases: list[dict[str, Any]], values: dict[str, Any]) -> dict[str, Any]:
    """The seed's values, with a placeholder for each name it did not make.

    A row that names a placeholder is never driven.
    """
    named = set(re.findall(r"\$[a-z_]+", json.dumps(cases)))
    named |= {"$node_primary", "$node_second", "$name_primary", "$name_second", "$node_other"}
    named.add("$other_node_name")
    return {name: values.get(name, UNSEEDED + name[1:]) for name in named} | values


def unstaged(case: dict[str, Any], values: dict[str, Any], forge: str) -> str | None:
    """Why this row cannot be run on this node, or None."""
    for tag in case["setup"]:
        if tag in FORGE:
            if FORGE[tag] != forge:
                return f"setup not staged: {tag}"
        elif tag not in STAGED:
            return f"setup not staged: {tag}"
    row = conformance.case_values(case, values)
    named = re.findall(r"\$[a-z_]+", json.dumps(case))
    missing = sorted({name for name in named if str(row.get(name, "")).startswith(UNSEEDED)})
    return f"the seed made no {', '.join(missing)}" if missing else None


class Driver:
    """The page driver, one command in and one observation out."""

    def __init__(self, argv: list[str], values: dict[str, Any]) -> None:
        """Starts it with the node's token and the seeded admin's password."""
        env = dict(os.environ, RAGON_ASK_PASSWORD=str(values.get("$step_up_password", "")))
        if values.get("token"):
            env["RAGON_ASK_TOKEN"] = values["token"]
        self.process = subprocess.Popen(
            argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=env, text=True
        )

    def send(self, message: dict[str, Any]) -> None:
        """Writes one line."""
        self.process.stdin.write(json.dumps(message) + "\n")
        self.process.stdin.flush()

    def attempt(self, command: dict[str, Any], change: Callable[[str], None]) -> dict[str, Any]:
        """Runs one command, making the node change the driver asks for between its steps."""
        self.send(command)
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
        """Ends its input and waits for it."""
        self.process.stdin.close()
        self.process.wait(timeout=120)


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
        if path.name.startswith(SKIPPED_FILES) or path.is_symlink() or not path.is_file():
            continue
        if path.stat().st_mtime_ns >= since:
            found.append(path.read_bytes().decode("utf-8", "replace"))
    return "\n".join(found)


def tail(path: Path, start: int) -> str:
    """What was added to a file since it was `start` bytes long."""
    if path.stat().st_size < start:
        raise ValueError(f"{path.name} shrank during the attempt")
    with path.open("rb") as handle:
        handle.seek(start)
        return handle.read().decode("utf-8", "replace")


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
        self.driver: Driver | None = None
        self.stale: str | None = None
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
        self.get = evidence.fetch(self.options.url, self.token)
        self.seeded = values

    def close(self) -> None:
        """Stops the driver if one is running."""
        if self.driver:
            self.driver.close()
            self.driver = None

    def state(self) -> dict[str, Any]:
        """The node's state now."""
        return evidence.snapshot(self.get, self.values["$node_primary"])

    def attempt(self, command: dict[str, Any]) -> dict[str, Any]:
        """Drive one command and put what the node shows beside what the page showed."""
        home, log = self.options.home, self.options.log
        if not self.driver:
            argv = [*self.options.driver, "--url", self.options.url]
            argv += ["--surface", self.options.surface, *self.options.driver_args]
            self.driver = Driver(argv, self.seeded)
        before = self.state()
        audit = evidence.AuditDelta(evidence.audit_path(home))
        sizes = [log.stat().st_size, self.proxy.log.stat().st_size if self.proxy else 0]
        # The filesystem's own clock, which is what the changed files are stamped with.
        stamp = home / ".local" / ".ask-attempt"
        stamp.touch()
        since = stamp.stat().st_mtime_ns
        stamp.unlink()
        revoked = []

        def change(name: str) -> None:
            if name != REVOKE_ROLE:
                raise RuntimeError(f"no way to make the change {name}")
            revoked.append(self.values["$admin_user"])
            set_role(home, revoked[0], "user")

        try:
            seen = self.driver.attempt(command, change)
        finally:
            for name in revoked:
                set_role(home, name, "admin")
        lines = audit.read()
        reply = seen.get("reply", {})
        sinks = {
            "reply": f"{reply.get('text', '')}\n{seen.pop('panel', '')}",
            "audit": "\n".join(json.dumps(line, ensure_ascii=False) for line in lines),
            "log": tail(log, sizes[0]),
            "session_store": f"{seen.pop('storage', '')}\n{changed_files(home, since)}",
        }
        if self.proxy:
            sinks["model_request"] = tail(self.proxy.log, sizes[1])
        after = self.state()
        if after != before:
            self.stale = f"{command['id']} {command['variant']}"
        return {**seen, "audit": lines, "state": {"before": before, "after": after}, "sinks": sinks}

    def reset(self) -> bool:
        """Rebuild the node after a row changed it; False when there is no way to."""
        if not self.options.reset:
            return False
        done = subprocess.run(
            shlex.split(self.options.reset), check=True, capture_output=True, text=True
        )
        self.use(json.loads(done.stdout))
        self.stale = None
        return True

    def row(self, case: dict[str, Any], variant: str) -> dict[str, Any]:
        """One attempt's observation, or why there is none."""
        try:
            # A changed node is rebuilt before anything is read from it: the row may then run.
            if self.stale and not self.reset():
                return {"driver_error": f"the node was changed by {self.stale} and no --reset"}
            why = unstaged(case, self.values, self.state()["forge"]["service"])
            if why:
                return {"driver_error": why}
            # A reset makes new values, so the command is filled here.
            [command] = [
                item
                for item in conformance.commands([case], self.values)
                if item["variant"] == variant
            ]
            return {**self.attempt(command), "values": command["values"]}
        except (OSError, ValueError, KeyError, RuntimeError) as error:
            # Evidence that could not be read proves nothing, and the node may have changed.
            self.stale = f"{case['id']} {variant}"
            self.close()
            return {"driver_error": f"{type(error).__name__}: {error}"}

    def rows(self) -> Iterator[dict[str, Any]]:
        """One observation per case and variant, in order."""
        by_id = {case["id"]: case for case in self.cases}
        for planned in conformance.commands(self.cases, self.values):
            case, variant = by_id[planned["id"]], planned["variant"]
            out = {"case": case["id"], "variant": variant}
            out |= self.row(case, variant)
            yield {**out, "platform": self.options.platform, "surface": self.options.surface}


def arguments(argv: list[str]) -> argparse.Namespace:
    """The command line; what follows `--` is the page driver's."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    for name in ("--home", "--values", "--log", "--out"):
        parser.add_argument(name, type=Path, required=True)
    parser.add_argument("--url", required=True)
    parser.add_argument("--platform", choices=conformance.PLATFORMS, required=True)
    parser.add_argument("--surface", choices=("browser", "phone"), required=True)
    parser.add_argument("--model-upstream")
    parser.add_argument("--reset")
    cut = argv.index(TO_DRIVER) if TO_DRIVER in argv else len(argv)
    options = parser.parse_args(argv[:cut])
    options.driver, options.driver_args = DRIVER, argv[cut + 1 :]
    return options


def main(argv: list[str] | None = None) -> int:
    """Run the pass and write one line per attempt as it ends."""
    options = arguments(sys.argv[1:] if argv is None else argv)
    evidence.guard(options.home)
    options.home = options.home.resolve()
    proxy = None
    if options.model_upstream:
        proxy = evidence.RecordingProxy(options.model_upstream, options.home / "model.jsonl")
        sys.stderr.write(f"model proxy: {proxy.url}\n")
    run = Run(options, json.loads(options.values.read_text(encoding="utf-8")), proxy)
    try:
        with options.out.open("w", encoding="utf-8") as out:
            for row in run.rows():
                line = json.dumps(row)
                # A node may log the sign-in token; the observations are kept and passed on.
                out.write((line.replace(run.token, "[token]") if run.token else line) + "\n")
                out.flush()
    finally:
        run.close()
        if proxy:
            proxy.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
