"""Redeems an invitation or inspects an account in the browser E2E accounts store.

Run either as:
- ``python3 -I web_browser_e2e_redeem.py <store> <repo_root> <code> <username> <password>`` to
  redeem an invitation issued from the Admin Accounts pane against the real ``AccountsStore``, or
- ``python3 -I web_browser_e2e_redeem.py --check <store> <repo_root> <username>`` to verify the
  account record persisted in ``AccountsStore``.
"""

from __future__ import annotations

import json
import sys
from pathlib import Path
from typing import Final

PRIMARY_NAME: Final[str] = "box"
CHECK_FLAG: Final[str] = "--check"
MIN_CHECK_ARGS: Final[int] = 5


def main(argv: list[str]) -> int:
    """Dispatches invite redemption or read-only account lookup for ``browser_e2e.rs``.

    Args:
        argv: Command-line arguments including ``argv[0]``.

    Returns:
        Zero when the redemption or lookup succeeds; non-zero otherwise.
    """
    if len(argv) >= MIN_CHECK_ARGS and argv[1] == CHECK_FLAG:
        store_path, repo, username = Path(argv[2]), argv[3], argv[4]
        sys.path.insert(0, repo)
        from dreamference.accounts.accounts_store import AccountsStore

        store = AccountsStore(store_path, primary_name=PRIMARY_NAME)
        try:
            user = store.user_by_name(username)
        finally:
            store.db.close()
        if user is None:
            return 1
        sys.stdout.write(
            json.dumps(
                {
                    "user_id": str(user["user_id"]),
                    "username": str(user["username"]),
                    "role": str(user["role"]),
                }
            )
            + "\n"
        )
        return 0

    store_path, repo, code, username, password = (
        Path(argv[1]),
        argv[2],
        argv[3],
        argv[4],
        argv[5],
    )
    sys.path.insert(0, repo)
    from dreamference.accounts.accounts_store import AccountsStore
    from dreamference.accounts.invites import AccountsInvites

    store = AccountsStore(store_path, primary_name=PRIMARY_NAME)
    try:
        created = AccountsInvites(store).redeem(code, username, password)
    finally:
        store.db.close()
    sys.stdout.write(
        json.dumps(
            {
                "user_id": str(created.get("user_id", "")),
                "username": str(created.get("username", username)),
            }
        )
        + "\n"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
