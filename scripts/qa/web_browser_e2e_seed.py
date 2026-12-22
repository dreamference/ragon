"""Seeds the accounts store of the browser end-to-end run (ragon-rs/web/tests/browser_e2e.rs).

Run as `python3 -I web_browser_e2e_seed.py <store> <repo root>`: it makes three real accounts in the
real accounts store and prints one JSON object with their ids and passwords on stdout. `ann` is an
ordinary account; `cat` holds an administrator-issued one-time password and must choose a new one
at the first sign-in (`must_change`), as does `dee`, whom the leftover-password check uses.
"""

from __future__ import annotations

import json
import sys
from pathlib import Path


def main(argv: list[str]) -> int:
    store_path, repo = Path(argv[1]), argv[2]
    sys.path.insert(0, repo)
    from dreamference.accounts.accounts_store import AccountsStore

    store = AccountsStore(store_path, primary_name="box")
    ann = store.create_user("ann", "ann-first-password")
    dan = store.create_user("dan", "dan-first-password")
    store.create_user("cat", "cat-original-password")
    one_time = store.reset_password("cat")
    cat = store.user_by_name("cat")
    store.create_user("dee", "dee-original-password")
    dee_one_time = store.reset_password("dee")
    dee = store.user_by_name("dee")
    print(
        json.dumps(
            {
                "ann": {"name": "ann", "password": "ann-first-password", "user_id": str(ann["user_id"])},
                "dan": {"name": "dan", "password": "dan-first-password", "user_id": str(dan["user_id"])},
                "cat": {"name": "cat", "one_time": one_time, "user_id": str(cat.get("user_id", ""))},
                "dee": {"name": "dee", "one_time": dee_one_time, "user_id": str(dee.get("user_id", ""))},
            }
        )
    )
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
