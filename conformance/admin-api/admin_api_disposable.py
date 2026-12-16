"""Writes, confirmation, replay, cancel and the operation routes, against a DISPOSABLE node.

    RAGON_ADMIN_KEY=... python3 admin_api_disposable.py --origin https://node:port \\
        --node NODE_ID --disposable NODE_ID --report report.json

This starts one real backup on the node and tries to cancel it: never point it at a node whose
data or uptime matters. `--disposable` repeats the node ID to say so.

Keys, from the environment only: RAGON_ADMIN_KEY (operate scope, may start a backup);
optionally RAGON_ADMIN_READ_KEY (read scope, same account), RAGON_ADMIN_OTHER_KEY (operate scope, another
account) and RAGON_ADMIN_FULL_KEY (admin scope; its requests are all ones the node must refuse).
A check whose key is not given is `unavailable`, not a pass. No key, response body or node data
goes into the report. Standard library only.
"""

from __future__ import annotations

import argparse
import json
import os
import ssl
import sys
import urllib.error
import urllib.parse
import urllib.request
import uuid
from collections.abc import Callable
from pathlib import Path

PREFIX = "/api/admin/v1"
# (method, path, key name or None, body or None, extra headers) -> (status, headers, body)
Send = Callable[[str, str, str | None, bytes | None, dict], tuple[int, dict, bytes]]
KEYS = {
    "operate": "RAGON_ADMIN_KEY",
    "read": "RAGON_ADMIN_READ_KEY",
    "other": "RAGON_ADMIN_OTHER_KEY",
    "full": "RAGON_ADMIN_FULL_KEY",
}


class Suite:
    def __init__(self, node: str, keys: set[str], send: Send):
        self.node = node
        self.keys = keys
        self.send = send
        self.base = f"{PREFIX}/nodes/{urllib.parse.quote(node, safe='')}/"
        self.results: list[dict] = []

    def record(self, name: str, verdict: str, why: str = "") -> None:
        self.results.append({"id": name, "verdict": verdict, "why": why})

    def check(
        self,
        name: str,
        expected: tuple[int, ...],
        method: str,
        path: str,
        key: str | None = "operate",
        body: object = None,
        headers: dict | None = None,
    ) -> tuple[dict, dict] | None:
        """One request; (headers, JSON body) when the node answered with an expected status."""
        if key is not None and key not in self.keys:
            self.record(name, "unavailable", f"{KEYS[key]} is not set")
            return None
        sent = dict(headers or {})
        data = None
        if body is not None:
            data = body if isinstance(body, bytes) else json.dumps(body).encode()
            sent.setdefault("Content-Type", "application/json")
        status, answered, raw = self.send(method, self.base + path, key, data, sent)
        if status not in expected:
            wanted = " or ".join(map(str, expected))
            self.record(name, "fail", f"status {status}, expected {wanted}")
            return None
        try:
            parsed = json.loads(raw) if raw else {}
        except ValueError:
            parsed = {}
        if not isinstance(parsed, dict):
            parsed = {}
        self.record(name, "pass")
        return answered, parsed

    def refusals(self) -> None:
        """Requests the node must refuse: nothing is started by any of them."""
        backup = {"nodes": [self.node]}

        def fresh() -> dict:
            return {"Idempotency-Key": str(uuid.uuid4())}

        self.check("noCredential", (404,), "POST", "backups:now", None, backup, fresh())
        self.check("readKeyCannotWrite", (403,), "POST", "backups:now", "read", backup, fresh())
        self.check("requestIdRequired", (400,), "POST", "backups:now", body=backup)
        unknown = {**backup, "notAField": 1}
        self.check("unknownField", (400,), "POST", "backups:now", body=unknown, headers=fresh())
        plain = {**fresh(), "Content-Type": "text/plain"}
        self.check("jsonOnly", (415,), "POST", "backups:now", body=backup, headers=plain)
        clean = {"node": self.node, "kind": "caches"}
        named = {"action": "storage.clean", "target": self.node, "nodeId": self.node}
        beyond = {**clean, "confirm": named}
        self.check(
            "operateKeyCannotAdmin", (403,), "POST", "storage:clean", body=beyond, headers=fresh()
        )
        self.check("confirmRequired", (428,), "POST", "storage:clean", "full", clean, fresh())
        other = {"action": "storage.clean", "target": "another-node", "nodeId": self.node}
        wrong = {**clean, "confirm": other}
        self.check("confirmNamesTheTarget", (400,), "POST", "storage:clean", "full", wrong, fresh())

    def backup(self) -> None:
        """One accepted command: its receipt, its replay and its operation."""
        request = {"Idempotency-Key": str(uuid.uuid4())}
        body = {"nodes": [self.node]}
        started = self.check("accepted", (202,), "POST", "backups:now", body=body, headers=request)
        if started is None:
            return
        headers, operation = started
        job = operation.get("id")
        if not isinstance(job, str) or not job:
            self.record("acceptedIsAnOperation", "fail", "no operation id")
            return
        here = f"operations/{urllib.parse.quote(job, safe='')}"
        named = headers.get("location", "") == self.base + here
        self.record("location", "pass" if named else "fail", "" if named else "no operation path")
        replay = self.check("replay", (202,), "POST", "backups:now", body=body, headers=request)
        if replay is not None and replay[1].get("id") != job:
            self.record("replayIsTheSameOperation", "fail", "another operation id")
        self.check(
            "changedInputUnderOneId", (409,), "POST", "backups:now", body={}, headers=request
        )
        read = self.check("operation", (200,), "GET", here)
        if read is not None and read[1].get("id") != job:
            self.record("operationIsTheOneAsked", "fail", "another operation id")
        self.check("operationIsPrivate", (404,), "GET", here, "other")
        # Cancel is a command, so it needs its own request ID. A key that may not run the
        # action does not see the job either: 403 and 404 are both refusals.
        stop = f"{here}:cancel"
        for name, expected, key in (
            ("readKeyCannotCancel", (403, 404), "read"),
            ("othersCannotCancel", (404,), "other"),
            # A backup that has ended is answered without cancelling.
            ("cancel", (202, 409), "operate"),
        ):
            fresh = {"Idempotency-Key": str(uuid.uuid4())}
            self.check(name, expected, "POST", stop, key, {}, fresh)
        self.check("log", (200,), "GET", f"{here}/log")
        self.check("noArtifact", (200, 404), "GET", f"{here}/artifact")


def run(node: str, keys: set[str], send: Send) -> dict:
    suite = Suite(node, keys, send)
    suite.refusals()
    suite.backup()
    return {"results": suite.results}


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def https_send(origin: str, keys: dict[str, str], cafile: str | None) -> Send:
    """Requests to one HTTPS origin: certificate checked, no proxy, no redirect."""
    context = ssl.create_default_context(cafile=cafile)
    opener = urllib.request.build_opener(
        urllib.request.ProxyHandler({}), urllib.request.HTTPSHandler(context=context), _NoRedirect()
    )

    def send(method, path, key, data, headers):
        headers = {"Accept": "application/json", **headers}
        if key is not None:
            headers["Authorization"] = "Bearer " + keys[key]
        url = origin.rstrip("/") + path
        request = urllib.request.Request(url, data=data, headers=headers, method=method)
        try:
            with opener.open(request, timeout=30) as reply:
                found = {k.lower(): v for k, v in reply.headers.items()}
                return reply.status, found, reply.read(1 << 23)
        except urllib.error.HTTPError as error:
            found = {k.lower(): v for k, v in error.headers.items()}
            return error.code, found, error.read(1 << 20)

    return send


def main(argv: list[str] | None = None, send: Send | None = None) -> int:
    parser = argparse.ArgumentParser(description="Admin API writes, on a disposable node only.")
    parser.add_argument("--origin", default=os.environ.get("RAGON_ADMIN_URL", ""))
    parser.add_argument("--node", required=True)
    parser.add_argument(
        "--disposable", required=True, help="the node ID again: its data and uptime do not matter"
    )
    parser.add_argument(
        "--cafile", help="the node's certificate authority, when the system does not hold it"
    )
    parser.add_argument("--report", type=Path)
    args = parser.parse_args(argv)
    if args.disposable != args.node:
        parser.error("--disposable must repeat --node")
    keys = {name: os.environ[env] for name, env in KEYS.items() if os.environ.get(env)}
    if send is None:
        origin = urllib.parse.urlsplit(args.origin)
        if (
            "operate" not in keys
            or origin.scheme != "https"
            or not origin.hostname
            or origin.path not in ("", "/")
        ):
            parser.error("set --origin to the node's HTTPS origin and RAGON_ADMIN_KEY")
        send = https_send(args.origin, keys, args.cafile)
    try:
        report = run(args.node, set(keys), send)
    except (OSError, ValueError) as error:
        print(f"could not run: {type(error).__name__}", file=sys.stderr)
        return 2
    totals = {
        v: sum(r["verdict"] == v for r in report["results"])
        for v in ("pass", "fail", "unavailable")
    }
    for result in report["results"]:
        if result["verdict"] != "pass":
            print(f"{result['verdict']:12} {result['id']}: {result['why']}")
    print(" ".join(f"{name}={count}" for name, count in totals.items()))
    if args.report:
        args.report.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    return 1 if totals["fail"] else 0


if __name__ == "__main__":
    sys.exit(main())
