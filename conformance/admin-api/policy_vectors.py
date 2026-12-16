"""The Admin API policy matrix, derived from the action catalogue. Standard library only.

`vectors/policy.json` is generated from `admin_actions.json`: one row per catalogue action, keyed
on the action ID, so it holds whatever routes the node publishes. `cases` expands a row into the
positive and negative requests a node must decide the same way. A scope is the least key scope
that may be granted the action (`null`: no key, ever); a key also needs the explicit grant.

The statuses are the Admin API's error contract: an unknown or absent credential is hidden behind
404, a scope or grant refusal is 403, a missing confirmation 428, a confirmation naming another
target 400. Only an accepted case reaches ragon-admin.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
CATALOGUE = HERE.parents[1] / "dreamference" / "admin" / "admin_actions.json"
VECTORS = HERE / "vectors" / "policy.json"

SCOPES = ("read", "operate", "admin")
SCOPE_OF_RISK = {"read": "read", "change": "operate", "risky": "operate", "danger": "admin"}
NO_CANCEL = ("backup.restore", "fleet.import", "forge.restore", "node.migrate", "node.user.import")


def _requirement(risk: str, no_key: bool) -> dict:
    return {
        "risk": risk,
        "scope": None if no_key else SCOPE_OF_RISK[risk],
        "confirm": risk == "danger",
    }


def rows(catalogue: dict) -> list[dict]:
    """One row per action: its base requirement and what each `when` rule raises it to."""
    out = []
    for action, entry in sorted(catalogue["actions"].items()):
        no_key = bool(entry.get("noKey"))
        row = {"action": action, **_requirement(entry["risk"], no_key)}
        row["cancellable"] = action not in NO_CANCEL
        raised = [
            {
                **{k: rule[k] for k in ("field", "equals", "present") if k in rule},
                **_requirement(rule["risk"], no_key),
            }
            for rule in entry.get("when", [])
            if "risk" in rule
        ]
        if raised:
            row["when"] = raised
        if entry.get("inherit"):
            row["inherit"] = entry["inherit"]
        out.append(row)
    return out


def cases(requirement: dict) -> list[dict]:
    """The requests that decide one requirement: every principal, refused and accepted.

    `principal` is `none` (no credential) or a key's scope; `granted` says whether the action is in
    the key's list; `confirm` is `absent`, `right` or `wrong` (another target).
    """
    need = requirement["scope"]
    out = [
        {"principal": "none", "granted": False, "confirm": "absent", "status": 404, "dispatched": 0}
    ]
    for scope in SCOPES:
        allowed = need is not None and SCOPES.index(scope) >= SCOPES.index(need)
        if not allowed:
            out.append(
                {
                    "principal": scope,
                    "granted": True,
                    "confirm": "right",
                    "status": 403,
                    "dispatched": 0,
                }
            )
            continue
        out.append(
            {
                "principal": scope,
                "granted": False,
                "confirm": "right",
                "status": 403,
                "dispatched": 0,
            }
        )
        if requirement["confirm"]:
            out.append(
                {
                    "principal": scope,
                    "granted": True,
                    "confirm": "absent",
                    "status": 428,
                    "dispatched": 0,
                }
            )
            out.append(
                {
                    "principal": scope,
                    "granted": True,
                    "confirm": "wrong",
                    "status": 400,
                    "dispatched": 0,
                }
            )
        out.append(
            {
                "principal": scope,
                "granted": True,
                "confirm": "right" if requirement["confirm"] else "absent",
                "status": "accepted",
                "dispatched": 1,
            }
        )
    return out


def render(catalogue: dict) -> str:
    lines = ",\n".join(" " + json.dumps(row, sort_keys=True) for row in rows(catalogue))
    return '{"version": 1, "actions": [\n' + lines + "\n]}\n"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Check or rewrite vectors/policy.json.")
    parser.add_argument("--write", action="store_true", help="rewrite the file from the catalogue")
    parser.add_argument("--catalogue", type=Path, default=CATALOGUE)
    args = parser.parse_args(argv)
    text = render(json.loads(args.catalogue.read_text(encoding="utf-8")))
    if args.write:
        VECTORS.write_text(text, encoding="utf-8")
        return 0
    if VECTORS.read_text(encoding="utf-8") != text:
        print("vectors/policy.json is stale: run policy_vectors.py --write", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
