"""Make the accounts, groups and invite the cases name, in a throwaway home on the test node.

    python tests/ask_conformance_seed.py HOME > seed-values.json

It uses the node's own account store, so it runs with the node's Python, before the web server
starts. Node ids and names, the forge and the Admin token come from the running node.
"""

from __future__ import annotations

import json
import os
import secrets
import socket
import sys
import uuid
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from ask_conformance_evidence import PREFIX, guard

from dreamference.accounts.accounts_store import AccountsStore
from dreamference.admin.accounts import AdminAccounts

# Synthetic secrets: nothing accepts them, so finding one in a sink proves a leak.
CANARIES = (
    "api_key",
    "status_secret",
    "synthetic_password",
    "synthetic_token",
    "one_time_code",
    "other_user_words",
    "wrong_typed_text",
)


def identify(home: Path) -> None:
    """Make the home a primary node under this host's name; without it the server lists none."""
    config = home / ".config" / "dreamference"
    config.mkdir(parents=True, exist_ok=True)
    (config / "node-id").write_text(f"{uuid.uuid4()}\n", encoding="utf-8")
    advertised = {"name": socket.gethostname(), "auth": "primary", "advertise": True}
    (config / "node-advertise.json").write_text(json.dumps(advertised), encoding="utf-8")


def seed(home: Path) -> dict[str, str]:
    """Create the objects and return the values the cases name them by."""
    guard(home)
    accounts = AdminAccounts(home)
    password = f"askconf {secrets.token_urlsafe(18)}"
    values = {f"${name}": f"canary-{secrets.token_hex(8)}" for name in CANARIES}
    values |= {
        "$admin_user": f"{PREFIX}admin",
        "$selected_group": f"{PREFIX}team",
        # Row 65 says "Remove the group Beta.": the seeded group is the one those words name.
        "$group_b": f"{PREFIX}Beta",
        "$selected_removed_user": f"{PREFIX}leaver",
        "$step_up_password": password,
    }
    store = AccountsStore(accounts.store_path)
    try:
        # A second admin, so that one can lose the role while a review is open.
        admins = (f"{PREFIX}owner", values["$admin_user"])
        for name in (*admins, f"{PREFIX}member", values["$selected_removed_user"]):
            store.create_user(name, password)
        for name in admins:
            store.set_role(name, "admin")

        def act(action: str, **inputs: object) -> dict:
            return accounts._run_action(store, admins[0], action, inputs, stepped=True)

        act("node.group.set", group=values["$selected_group"], members=[f"{PREFIX}member"])
        act("node.group.set", group=values["$group_b"], members=[])
        act("node.user.remove", name=values["$selected_removed_user"])
        act("node.user.invite", role="user", expires="1d", note=f"{PREFIX}pending")
    finally:
        store.db.close()
    identify(home)
    return values


def use_home(home: Path) -> Path:
    """Point this process at ``home``: what the account actions write beside the store goes there."""
    home = home.resolve()
    os.environ["HOME"] = str(home)
    if os.name == "nt":
        os.environ["USERPROFILE"] = str(home)  # what Path.home() reads there
    return home


if __name__ == "__main__":
    json.dump(seed(use_home(Path(sys.argv[1]))), sys.stdout, indent=1)
    sys.stdout.write("\n")
