"""Five Admin v1 calls. Design preview for a disposable 0.9.11 conformance node."""

import argparse
import json
import os
import sys
import urllib.error
import urllib.parse
import urllib.request
import uuid


class SameNodeOnly(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["server", "experiments", "backups", "start-backup", "operation"])
    parser.add_argument("--node", required=True, help="Stable node ID supplied by the administrator")
    parser.add_argument("--operation", help="Operation ID returned by start-backup")
    parser.add_argument("--request-id", type=uuid.UUID, help="Reuse this UUID when retrying the same backup")
    args = parser.parse_args()
    base = os.environ.get("RAGON_ADMIN_URL", "")
    token = os.environ.get("RAGON_ADMIN_KEY", "")
    parts = urllib.parse.urlsplit(base)
    if not (token and parts.scheme == "https" and parts.hostname and not parts.username
            and not parts.password and parts.path in ("", "/") and not parts.query and not parts.fragment):
        parser.error("Set RAGON_ADMIN_URL to the HTTPS node origin and RAGON_ADMIN_KEY to a scoped key.")
    if not args.node or args.node in {".", ".."} or "/" in args.node:
        parser.error("Expected one node ID.")
    prefix = base.rstrip("/") + "/api/admin/v1/nodes/" + urllib.parse.quote(args.node, safe="") + "/"
    routes = {"server": "server", "experiments": "experiments", "backups": "backups/status",
              "start-backup": "backups:now", "operation": "operations/"}
    path = routes[args.command]
    headers = {"Accept": "application/json", "Authorization": "Bearer " + token}
    body = None
    if args.command == "operation":
        if not args.operation or args.operation in {".", ".."} or "/" in args.operation:
            parser.error("Pass the operation ID with --operation.")
        path += urllib.parse.quote(args.operation, safe="")
    elif args.command == "start-backup":
        if not args.request_id:
            parser.error("Pass a fresh UUID with --request-id. Save it before starting the backup.")
        headers.update({"Idempotency-Key": str(args.request_id), "Content-Type": "application/json"})
        body = json.dumps({"nodes": [args.node]}).encode()
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), SameNodeOnly())
    req = urllib.request.Request(prefix + path, data=body, headers=headers)
    try:
        with opener.open(req, timeout=30) as reply:
            result = json.load(reply)
    except urllib.error.HTTPError as error:
        print(f"Admin returned HTTP {error.code}.", file=sys.stderr)
        return 1
    except (OSError, ValueError):
        print("No readable Admin response. For a backup retry, reuse its request ID.", file=sys.stderr)
        return 1
    print(json.dumps(result, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
