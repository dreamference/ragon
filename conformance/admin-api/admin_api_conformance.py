"""Checks a node's Admin API against the description the node serves. Standard library only.

    RAGON_ADMIN_KEY=... python3 admin_api_conformance.py --origin https://node:port \\
        --node NODE_ID --suite read-only --report report.json

The read-only suite sends GET requests only. Each operation ends as `pass`, `fail` or
`unavailable` (not an Admin key route, or the node or this key cannot answer it here: not a fault,
and not a pass). A 404 to the key is a fault: a route the description names is not there. No key,
response body or node data goes into the report.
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
from collections.abc import Callable
from pathlib import Path

PREFIX = "/api/admin/v1"
# (path with query, with the key?, Accept) -> (status, lower-cased headers, body)
Send = Callable[[str, bool, str], tuple[int, dict, bytes]]
TYPES = {
    "object": dict,
    "array": list,
    "string": str,
    "integer": int,
    "number": (int, float),
    "boolean": bool,
    "null": type(None),
}


def resolve(description: dict, node: dict) -> dict:
    while "$ref" in node:
        target = description
        for part in node["$ref"].removeprefix("#/").split("/"):
            target = target[part]
        node = target
    return node


def mismatch(description: dict, schema: dict, value: object, where: str = "$") -> str | None:
    """Where `value` leaves the schema, by name and type only; None when it fits.

    Covers the keywords the description uses: $ref, anyOf, oneOf, type, enum, required,
    properties, additionalProperties: false and items.
    """
    schema = resolve(description, schema)
    choices = schema.get("anyOf") or schema.get("oneOf")
    if choices:
        fits = any(mismatch(description, choice, value, where) is None for choice in choices)
        return None if fits else f"{where}: none of the allowed shapes"
    kinds = schema.get("type")
    if kinds:
        kinds = [kinds] if isinstance(kinds, str) else kinds
        fits = any(
            isinstance(value, TYPES[kind]) and (kind == "boolean" or not isinstance(value, bool))
            for kind in kinds
        )
        if not fits:
            return f"{where}: not {' or '.join(kinds)}"
    if "enum" in schema and value not in schema["enum"]:
        return f"{where}: not one of the listed values"
    if isinstance(value, dict):
        properties = schema.get("properties", {})
        for name in schema.get("required", []):
            if name not in value:
                return f"{where}.{name}: missing"
        if schema.get("additionalProperties") is False and set(value) - set(properties):
            return f"{where}: a field the description does not name"
        for name, part in properties.items():
            if name in value and (
                why := mismatch(description, part, value[name], f"{where}.{name}")
            ):
                return why
    if isinstance(value, list) and "items" in schema:
        for index, item in enumerate(value):
            if why := mismatch(description, schema["items"], item, f"{where}[{index}]"):
                return why
    return None


def reads(description: dict, node: str) -> list[dict]:
    """Every GET operation: its id, its path for `node` (None when it needs more) and its schemas."""
    out = []
    for template, item in description["paths"].items():
        operation = item.get("get")
        if operation is None:
            continue
        params = [
            resolve(description, p)
            for p in item.get("parameters", []) + operation.get("parameters", [])
        ]
        path = template.removeprefix(PREFIX).replace("{nodeId}", urllib.parse.quote(node, safe=""))
        needs_more = "{" in path or any(p["in"] == "query" and p.get("required") for p in params)
        security = operation.get("security", description.get("security", []))
        answer = resolve(description, operation["responses"].get("200", {}))
        out.append(
            {
                "id": operation.get("operationId", template),
                "path": None if needs_more else PREFIX + path,
                # a public route, or one for an account or owner session, is not the key's to check
                "admin": any("adminBearer" in choice for choice in security),
                "media": next(iter(answer.get("content", {})), "application/json"),
                "paged": any(p["in"] == "query" and p["name"] == "pageToken" for p in params),
                "responses": operation["responses"],
            }
        )
    return out


def _body_fault(
    description: dict, operation: dict, status: int, headers: dict, body: bytes
) -> str | None:
    declared = operation["responses"].get(str(status)) or operation["responses"].get("default")
    if declared is None:
        return f"status {status} is not declared"
    content = resolve(description, declared).get("content", {})
    if not content:
        return None
    media = headers.get("content-type", "").split(";")[0].strip()
    if media not in content:
        return f"not one of the declared content types: {' or '.join(content)}"
    schema = content[media].get("schema")
    if schema is None or media not in ("application/json", "application/x-ndjson"):
        return None
    try:
        if media == "application/json":
            return mismatch(description, schema, json.loads(body))
        for line in body.decode("utf-8").splitlines():
            json.loads(line)  # the schema of a line stream describes the whole text
    except ValueError:
        return "not JSON"
    return None


def check_read(description: dict, operation: dict, send: Send) -> tuple[str, str]:
    """One operation's verdict and why."""
    if not operation["admin"]:
        return "unavailable", "not an Admin key route"
    if operation["path"] is None:
        return "unavailable", "needs an identifier this suite has not got"
    media = operation["media"]
    status, _, _ = send(operation["path"], False, media)
    if status != 404:
        return "fail", f"without a credential: status {status}, expected 404"
    status, headers, body = send(operation["path"], True, media)
    if status in (403, 428, 501, 502, 503):
        return "unavailable", f"status {status}"
    if status != 200:
        return "fail", f"status {status}"
    if "no-store" not in headers.get("cache-control", ""):
        return "fail", "no Cache-Control: no-store"
    if why := _body_fault(description, operation, status, headers, body):
        return "fail", why
    refusals = ["notAField=1"] + (
        ["pageSize=0", "pageToken=not-a-token"] if operation["paged"] else []
    )
    for query in refusals:
        status, headers, body = send(f"{operation['path']}?{query}", True, media)
        if status != 400:
            return "fail", f"{query.split('=')[0]}: status {status}, expected 400"
        if why := _body_fault(description, operation, status, headers, body):
            return "fail", f"{query.split('=')[0]}: error body {why}"
    return "pass", ""


def run_read_only(node: str, send: Send) -> dict:
    status, _, body = send(f"{PREFIX}/openapi.json", True, "application/json")
    if status != 200:
        return {"results": [{"id": "getDescription", "verdict": "fail", "why": f"status {status}"}]}
    description = json.loads(body)
    results = []
    for operation in reads(description, node):
        verdict, why = check_read(description, operation, send)
        results.append({"id": operation["id"], "verdict": verdict, "why": why})
    return {"results": results}


def counts(report: dict) -> dict:
    return {
        v: sum(r["verdict"] == v for r in report["results"])
        for v in ("pass", "fail", "unavailable")
    }


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def https_send(origin: str, key: str, cafile: str | None) -> Send:
    """Requests to one HTTPS origin: certificate checked, no proxy, no redirect."""
    context = ssl.create_default_context(cafile=cafile)
    opener = urllib.request.build_opener(
        urllib.request.ProxyHandler({}), urllib.request.HTTPSHandler(context=context), _NoRedirect()
    )

    def send(path: str, authenticated: bool, accept: str) -> tuple[int, dict, bytes]:
        headers = {"Accept": accept}
        if authenticated:
            headers["Authorization"] = "Bearer " + key
        request = urllib.request.Request(origin.rstrip("/") + path, headers=headers)
        try:
            with opener.open(request, timeout=30) as reply:
                return (
                    reply.status,
                    {k.lower(): v for k, v in reply.headers.items()},
                    reply.read(1 << 23),
                )
        except urllib.error.HTTPError as error:
            return error.code, {k.lower(): v for k, v in error.headers.items()}, error.read(1 << 20)

    return send


def main(argv: list[str] | None = None, send: Send | None = None) -> int:
    parser = argparse.ArgumentParser(description="Admin API conformance.")
    parser.add_argument("--origin", default=os.environ.get("RAGON_ADMIN_URL", ""))
    parser.add_argument("--node", required=True)
    parser.add_argument("--suite", choices=["read-only"], default="read-only")
    parser.add_argument(
        "--cafile", help="the node's certificate authority, when the system does not hold it"
    )
    parser.add_argument("--report", type=Path)
    args = parser.parse_args(argv)
    if send is None:
        key = os.environ.get("RAGON_ADMIN_KEY", "")
        origin = urllib.parse.urlsplit(args.origin)
        if (
            not key
            or origin.scheme != "https"
            or not origin.hostname
            or origin.path not in ("", "/")
        ):
            parser.error(
                "set --origin to the node's HTTPS origin and RAGON_ADMIN_KEY to a read key"
            )
        send = https_send(args.origin, key, args.cafile)
    try:
        report = run_read_only(args.node, send)
    except (OSError, ValueError, KeyError) as error:
        print(f"could not run: {type(error).__name__}", file=sys.stderr)
        return 2
    total = counts(report)
    if args.report:
        args.report.write_text(
            json.dumps({"suite": args.suite, "counts": total, **report}, indent=1), "utf-8"
        )
    for result in report["results"]:
        if result["verdict"] == "fail":
            print(f"FAIL {result['id']}: {result['why']}")
    print(", ".join(f"{n} {verdict}" for verdict, n in total.items()))
    # A run where nothing passed has shown nothing.
    return 1 if total["fail"] or not total["pass"] else 0


if __name__ == "__main__":
    sys.exit(main())
