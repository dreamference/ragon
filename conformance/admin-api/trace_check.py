"""Holds a recorded request trace to the Admin API's description. Standard library only.

A trace is JSON lines, one per request the page or client made at its network or IPC boundary:

    {"screen": "14", "kind": "fetch", "method": "GET", "path": "/api/admin/v1/nodes",
     "query": ["pageSize"], "idempotencyKey": false, "crossOrigin": false}

`kind` is `fetch`, `form`, `download`, `document`, `asset`, `socket` or `ipc`. The recorder keeps
no header, body or query value, so a trace holds no secret. Every `fetch`, `form` and `download`
must be an operation of the node's `openapi.json`; `document` and `asset` must be listed; anything
else, including the legacy `/api/admin/run` wire, is a violation.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path
from urllib.parse import unquote

PREFIX = "/api/admin/v1"
CALLS = ("fetch", "form", "download")
METHODS = ("get", "post", "put", "patch", "delete", "head")


def operations(description: dict) -> list[dict]:
    """The description's operations: method, path pattern, declared query names, idempotency."""
    out = []
    for template, item in description["paths"].items():
        full = template if template.startswith(PREFIX) else PREFIX + template
        parts = re.split(r"(\{[^}]+\})", full)
        pattern = "".join("[^/:]+" if part.startswith("{") else re.escape(part) for part in parts)
        for method, operation in item.items():
            if method not in METHODS:
                continue
            params = [
                _resolve(description, p)
                for p in item.get("parameters", []) + operation.get("parameters", [])
            ]
            out.append(
                {
                    "method": method.upper(),
                    "template": full,
                    "pattern": re.compile(pattern),
                    "literal": sum(len(p) for p in parts if not p.startswith("{")),
                    "query": {p["name"] for p in params if p["in"] == "query"},
                    "idempotency": any(
                        p["in"] == "header"
                        and p["name"].lower() == "idempotency-key"
                        and p.get("required", False)
                        for p in params
                    ),
                }
            )
    return sorted(out, key=lambda op: -op["literal"])


def _resolve(description: dict, node: dict) -> dict:
    while "$ref" in node:
        target = description
        for part in node["$ref"].removeprefix("#/").split("/"):
            target = target[part]
        node = target
    return node


def _plain(path: str) -> bool:
    """Whether no segment hides a separator or a dot segment, percent-encoded or not."""
    if "?" in path or "#" in path or "\\" in path:
        return False
    for segment in path.split("/"):
        decoded = unquote(segment)
        if decoded in (".", "..") or any(mark in decoded for mark in ("/", "\\", "%")):
            return False
    return True


def violations(
    trace: list[dict], description: dict, assets: set[str], documents: set[str]
) -> list[str]:
    """Why each request of the trace is not one an API-only client may make; empty when clean."""
    known = operations(description)
    found = []
    for request in trace:
        kind, method, path = request.get("kind"), request.get("method", ""), request.get("path", "")
        where = f"screen {request.get('screen', '?')}: {kind} {method} {path}"
        why = None
        if request.get("crossOrigin"):
            why = "another origin"
        elif not _plain(path):
            why = "not a plain path"
        elif kind == "asset":
            why = None if method == "GET" and path in assets else "not a listed asset"
        elif kind == "document":
            why = None if method == "GET" and path in documents else "not a listed page"
        elif kind not in CALLS:
            why = "a private channel"
        else:
            operation = next(
                (op for op in known if op["method"] == method and op["pattern"].fullmatch(path)),
                None,
            )
            if operation is None:
                why = "not a documented operation"
            elif set(request.get("query", [])) - operation["query"]:
                why = "an undeclared query field"
            elif operation["idempotency"] and not request.get("idempotencyKey"):
                why = "no Idempotency-Key"
        if why:
            found.append(f"{where}: {why}")
    return found


def read_trace(path: Path) -> list[dict]:
    return [
        json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()
    ]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Check a request trace against the Admin API description."
    )
    parser.add_argument("trace", type=Path)
    parser.add_argument("--openapi", type=Path, required=True)
    parser.add_argument("--allow", type=Path, help='JSON {"assets": [...], "documents": [...]}')
    args = parser.parse_args(argv)
    allow = json.loads(args.allow.read_text(encoding="utf-8")) if args.allow else {}
    trace = read_trace(args.trace)
    found = violations(
        trace,
        json.loads(args.openapi.read_text(encoding="utf-8")),
        set(allow.get("assets", [])),
        set(allow.get("documents", [])),
    )
    for line in found:
        print(line)
    print(f"{len(trace)} requests, {len(found)} violations", file=sys.stderr)
    return 1 if found or not trace else 0


if __name__ == "__main__":
    sys.exit(main())
