"""The Admin API policy matrix, derived from the action catalogue. Standard library only.

`vectors/policy.json` is generated from `admin_actions.json`: one row per catalogue action, keyed
on the action ID, so it holds whatever routes the node publishes. `cases` expands a row into the
positive and negative requests a node must decide the same way. A scope is the least key scope
that may be granted the action (`null`: no key, ever: `noKey`, a root approval, or delegating access); a key also needs the
explicit grant.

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
# The audit's default until the owner rules: delegating access, taking a secret and approving a root
# step stay with a signed-in person. These need no root step and are not `noKey`, yet no key gets them.
HUMAN_ONLY = (
    "chat.repos.full-access",
    "fleet.import",
    "fleet.run",
    "forge.password",
    "matrix.add-user",
    "node.service-key.rotate",
    "node.user.import",
    "node.user.promote",
    "node.user.reset",
    "signal.trust",
)
# Removals and revocations the catalogue rates below `danger`, confirmed like `danger` ones.
DESTRUCTIVE = (
    "adapter.remove",
    "admin.key.revoke",
    "cert.revoke",
    "chat.group.member-remove",
    "clear.tensorize-cache",
    "node.balancer.remove",
    "node.group.remove",
    "node.user.invite-revoke",
    "server.remove",
    "storage.clean",
)
NO_CANCEL = ("backup.restore", "fleet.import", "forge.restore", "node.migrate", "node.user.import")


def _requirement(action: str, entry: dict, risk: str, long: bool) -> dict:
    destructive = action in DESTRUCTIVE or risk == "danger"
    if entry.get("noKey") or entry["root"] != "none" or action in HUMAN_ONLY:
        scope = None
    elif destructive:
        scope = "admin"
    elif risk == "read" and long:
        scope = "operate"  # a long read starts a job, which a read key never does
    else:
        scope = SCOPE_OF_RISK[risk]
    return {"risk": risk, "scope": scope, "confirm": destructive}


def rows(catalogue: dict) -> list[dict]:
    """One row per action: its base requirement and what each `when` rule raises it to."""
    out = []
    for action, entry in sorted(catalogue["actions"].items()):
        base = _requirement(action, entry, entry["risk"], entry["long"])
        row = {"action": action, **base, "cancellable": action not in NO_CANCEL}
        raised = []
        for rule in entry.get("when", []):
            risk = rule.get("risk", entry["risk"])
            need = _requirement(action, entry, risk, entry["long"] or rule.get("long", False))
            if rule.get("keyRefused"):
                need["scope"] = None
            if need != base:  # a rule may raise the class, or only turn a read into a job
                raised.append(
                    {**{k: rule[k] for k in ("field", "equals", "present") if k in rule}, **need}
                )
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
    named = "right" if requirement["confirm"] else "absent"
    for scope in SCOPES:
        allowed = need is not None and SCOPES.index(scope) >= SCOPES.index(need)
        if not allowed:
            out.append(
                {
                    "principal": scope,
                    "granted": True,
                    "confirm": named,
                    "status": 403,
                    "dispatched": 0,
                }
            )
            continue
        out.append(
            {
                "principal": scope,
                "granted": False,
                "confirm": named,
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
