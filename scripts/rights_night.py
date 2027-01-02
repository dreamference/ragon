"""Check release activity and record this dispatch's two package-right trials."""

import hashlib
import http.client
import json
import os
import re
import sys
import tempfile
from contextlib import closing
from datetime import UTC, datetime, timedelta
from http import HTTPStatus
from pathlib import Path
from urllib.parse import parse_qs, urlencode, urlsplit

import rights_image as image
import rights_manifest as inventory

CHECK = "check"
VERIFY = "verify"
WRITER = "try"
GREEN = "green"
DENIED = "denied"
DEFERRED = "deferred"
NEXT_LINK = re.compile(r'<https://api\.github\.com(/[^ <>]+)>;\s*rel="next"')
RELEASE_WORKFLOWS = ("release.yml", "release-promote.yml", "resign-sources.yml")
# Separate requests never give one snapshot, so a new release or repeated state changes can escape.
STATES = ("requested", "pending", "waiting", "queued", "in_progress", "waiting", "queued")
WORKFLOW = inventory.DEFAULT.with_name("release-rights.yml")
REPO = "dreamference/ragon"
CAUSES = {
    GREEN: {"verified"},
    "red": {DENIED, "digest-mismatch"},
    "missing": {
        "unavailable",
        "pin",
        "media-type",
        "digest-mismatch",
        "credential",
        "invalid-input",
        DEFERRED,
        "receipt",
    },
}
READ = {"contents": "read", "actions": "read", "packages": "read"}
WRITE = {**READ, "packages": "write"}


def unique_fields(pairs):
    """Reject ambiguous JSON fields in a release answer or receipt."""
    fields = dict(pairs)
    if len(fields) != len(pairs):
        raise ValueError
    return fields


def _empty_page(conn, path, headers):
    conn.request("GET", path, headers=headers)
    with conn.getresponse() as response:
        if response.status != HTTPStatus.OK:
            raise ValueError
        raw = response.read(image.MAX_BYTES + 1)
        if len(raw) > image.MAX_BYTES:
            raise ValueError
        answer = json.loads(raw, object_pairs_hook=unique_fields)
        if (
            type(answer["total_count"]) is not int
            or answer["total_count"] != 0
            or answer["workflow_runs"] != []
        ):
            raise ValueError
        return response.getheader("Link", "")


def _workflow_idle(conn, workflow, status, headers, repo=REPO):
    path = f"/repos/{repo}/actions/workflows/{workflow}/runs?"
    for page in range(1, 12):
        query = urlencode({"status": status, "page": page, "per_page": 100})
        link = _empty_page(conn, path + query, headers)
        if not link:
            return True
        next_links = [m[1] for part in link.split(",") if (m := NEXT_LINK.fullmatch(part.strip()))]
        if len(next_links) != 1:
            return False
        next_url = urlsplit(next_links[0])
        if next_url.path != path[:-1] or parse_qs(next_url.query) != {
            "status": [status],
            "page": [str(page + 1)],
            "per_page": ["100"],
        }:
            return False
    return False


def quiet(repo=REPO):
    """Only complete, empty result sets permit a write. Never follow a supplied URL."""
    named = {} if repo == REPO else {"repo": repo}
    try:
        headers = {
            "Authorization": "Bearer " + os.environ["GITHUB_TOKEN"],
            "User-Agent": "release-rights",
            "Accept": "application/vnd.github+json",
        }
        with closing(
            http.client.HTTPSConnection("api.github.com", timeout=8, context=image.tls_context())
        ) as conn:
            conn.set_debuglevel(0)
            return all(
                _workflow_idle(conn, workflow, state, headers, **named)
                for state in STATES
                for workflow in RELEASE_WORKFLOWS
            )
    except Exception:  # noqa: BLE001 - any unreadable answer defers
        return False


def binding(args):
    """Bind the settings, source, caller and run independently of row results."""
    ref = os.environ["GITHUB_REF"]
    head = os.environ["GITHUB_SHA"]
    run = os.environ["GITHUB_RUN_ID"]
    attempt = os.environ["GITHUB_RUN_ATTEMPT"]
    if (
        os.environ["GITHUB_REPOSITORY"] != REPO
        or not ref.startswith("refs/heads/")
        or not ref[11:]
        or not re.fullmatch("[a-f0-9]{40}", head)
        or not all(re.fullmatch("[1-9][0-9]*", v) for v in (run, attempt))
    ):
        raise ValueError
    digest = hashlib.sha256()
    for path in (
        Path(__file__),
        Path(image.__file__),
        Path(inventory.__file__),
        args.manifest,
        args.pin,
        WORKFLOW,
    ):
        digest.update(hashlib.sha256(path.read_bytes()).digest())
    digest.update(hashlib.sha256(os.environ["RIGHTS_IMAGE_TYPES"].encode()).digest())
    return {
        "repository": REPO,
        "workflow": WORKFLOW.name,
        "ref": ref,
        "line": ref[11:],
        "head": head,
        "run": run,
        "attempt": attempt,
        "digest": digest.hexdigest(),
    }


def result(row, outcome, cause):
    """Expose only the inventory identity and the closed result vocabulary."""
    return {
        "id": row["id"],
        "target": row["target"],
        "credential": row["credential"],
        "environment": row["environment"],
        "grant_page": inventory.grant_page(row),
        "outcome": outcome,
        "cause": cause,
    }


def trial(args, row, before_write, deferred):
    """Each image command gets a new directory. Its exit and fragment must agree."""
    try:
        key = row["id"]
        config = json.loads(args.pin.read_bytes())["model"]["engines"]["ragon"]
        reference = config["images"][image.PLATFORMS[key]]
        digest = reference.partition("@")[2]
        media = json.loads(os.environ["RIGHTS_IMAGE_TYPES"], object_pairs_hook=unique_fields).get(
            digest
        )
        if media not in image.MEDIA:
            return result(row, "missing", DEFERRED if deferred else "media-type")
        with tempfile.TemporaryDirectory() as folder:
            code = image.main(
                [
                    "--row",
                    key,
                    "--pin",
                    str(args.pin),
                    "--manifest",
                    str(args.manifest),
                    "--receipts",
                    folder,
                    "--media-type",
                    media,
                ],
                before_write=before_write,
                read_only=deferred,
            )
            fragment = json.loads((Path(folder) / (key + ".json")).read_bytes())
            if deferred:
                record = result(row, "missing", DEFERRED)
                record["control"] = (
                    "matched"
                    if code == image.EXIT["missing"]
                    and fragment["id"] == key
                    and fragment["cause"] == DEFERRED
                    else "unknown"
                )
                return record
            outcome, cause = fragment["outcome"], fragment["cause"]
            expected = result(row, outcome, cause)
            if (
                cause in CAUSES[outcome]
                and image.EXIT[outcome] == code
                and all(fragment.get(k) == v for k, v in expected.items())
            ):
                return expected
    except Exception:  # noqa: BLE001 - never disclose a private diagnostic
        return result(row, "missing", DEFERRED if deferred else "receipt")
    return result(row, "missing", "receipt")


def verify(record, expected, rows, not_before):
    """Require both current green rows with the expected dispatch binding."""
    stamp = datetime.fromisoformat(record["time"])
    now = datetime.now(UTC)
    return (
        now - timedelta(hours=24) <= stamp <= now
        and (not_before is None or stamp >= datetime.fromisoformat(not_before))
        and all(record[k] == v for k, v in expected.items())
        and record["job"] == WRITER
        and record["permissions"] == WRITE
        and record["caller_chain"] == [WORKFLOW.name, WRITER]
        and record["rows"] == [result(row, GREEN, "verified") for row in rows.values()]
    )


def summary(rows):
    """Print one public status line per inventory row."""
    for row in rows:
        if row["outcome"] == GREEN:
            message = "writable"
        elif row["cause"] == DENIED:
            message = "denied " + row["grant_page"]
        else:
            message = "not known (" + row["cause"] + ")"
        sys.stdout.write(f"{row['id']} {message}\n")


def main():
    """Return red for any row that lacks fresh proof of its right."""
    parser = image._Parser(description=__doc__, allow_abbrev=False)
    parser.add_argument("command", choices=[CHECK, "run", VERIFY])
    parser.add_argument("--receipt", type=Path, required=True)
    parser.add_argument("--pin", type=Path, default=image.PIN)
    parser.add_argument("--manifest", type=Path, default=inventory.DEFAULT)
    parser.add_argument("--not-before", help="earliest valid UTC evidence after a known rotation")
    args = parser.parse_args()
    try:
        if args.command != VERIFY:
            args.receipt.unlink(missing_ok=True)
        rows = inventory.load(args.manifest)
        expected = binding(args)
        if args.command == VERIFY:
            return int(
                not verify(
                    json.loads(args.receipt.read_bytes(), object_pairs_hook=unique_fields),
                    expected,
                    rows,
                    args.not_before,
                )
            )
        observed = datetime.now(UTC).isoformat()
        deferred = not quiet()
        if args.command == CHECK and not deferred:
            return 0

        def before_write():
            nonlocal deferred
            if deferred or not quiet():
                deferred = True
                raise image.ProbeError("missing", DEFERRED)

        results = [trial(args, row, before_write, deferred) for row in rows.values()]
        job = CHECK if args.command == CHECK else WRITER
        record = dict(
            expected,
            job=job,
            caller_chain=[WORKFLOW.name, job],
            permissions=READ if job == CHECK else WRITE,
            rows=results,
            time=observed,
        )
        image._save(args.receipt, record)
        summary(results)
        return int(any(row["outcome"] != GREEN for row in results))
    except Exception:  # noqa: BLE001 - never disclose a private diagnostic
        # A bad binding or unreadable inventory must not leave a usable receipt.
        for key in image.PLATFORMS:
            sys.stdout.write(f"{key} not known (invalid-input)\n")
        return 2


if __name__ == "__main__":
    sys.exit(main())
