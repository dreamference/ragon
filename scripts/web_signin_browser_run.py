#!/usr/bin/env python3
"""Run the browser sign-in spec (desktop/electron/e2e/web-signin.e2e.ts) for real, in every engine.

Starts the REAL accounts service in this process (own store, loopback port), creates a throwaway admin
and a user account, starts the built `signin_node` example (the real web router; see
tests/test_web_signin_real.py) on a loopback port with a scratch home, then runs the Playwright spec
once per surface: chromium, firefox, webkit and the phone viewport (chromium and webkit).

  web_signin_browser_run.py --node <signin_node> --electron <desktop/electron> [--surfaces chromium,firefox,...]

Exit 0 only when every surface ran and passed. Never touches the installed ragon or ports 3100, 8000, 18000.
"""

import argparse
import os
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from dreamference.accounts.accounts_service import AccountsService  # noqa: E402
from dreamference.accounts.accounts_store import AccountsStore  # noqa: E402

PORT = 38213
SURFACES = ["chromium", "firefox", "webkit", "chromium:phone", "webkit:phone"]


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--node", required=True)
    parser.add_argument("--electron", required=True)
    parser.add_argument("--surfaces", default=",".join(SURFACES))
    parser.add_argument("--grep", default="")
    args = parser.parse_args()
    base = Path(tempfile.mkdtemp(prefix="web-signin-browser-"))
    store = AccountsStore(base / "accounts.db", "node-a")
    httpd = AccountsService.server(AccountsService.build(store), 0)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    creds = base / "creds"
    creds.mkdir()
    for kind, role in (("admin", "admin"), ("user", "user")):
        name, secret = f"t-e2e-{kind}", "t-" + os.urandom(9).hex()
        store.create_user(name, secret)
        if role != "user":
            store.set_role(name, role)
        (creds / f"{kind}-user").write_text(name + "\n")
        (creds / f"{kind}-pass").write_text(secret + "\n")
    # A node serves one account (its owner's): the sign-in form is offered once the state folder names it.
    served = base / "node" / "home" / "web"
    served.mkdir(parents=True)
    admin_id = store.user_by_name("t-e2e-admin")["user_id"]
    (served / "served-account.json").write_text(f'{{"user_id": "{admin_id}", "username": "t-e2e-admin"}}')
    # A node serves one account: the user-role account gets a node of its own.
    served = base / "node-user" / "home" / "web"
    served.mkdir(parents=True)
    user_id = store.user_by_name("t-e2e-user")["user_id"]
    (served / "served-account.json").write_text(f'{{"user_id": "{user_id}", "username": "t-e2e-user"}}')
    nodes = [
        subprocess.Popen(
            [args.node, str(port), f"127.0.0.1:{httpd.server_address[1]}", str(base / name)],
            stdout=subprocess.PIPE,
            stderr=(base / f"{name}.log").open("w"),
            text=True,
        )
        for port, name in ((PORT, "node"), (PORT + 1, "node-user"))
    ]
    failed = 0
    try:
        for node in nodes:
            assert node.stdout.readline().startswith("listening")
        for surface in args.surfaces.split(","):
            engine, _, viewport = surface.partition(":")
            env = {
                **os.environ,
                "RAGON_WEB_SIGNIN_URL": f"http://127.0.0.1:{PORT}/",
                "RAGON_WEB_SIGNIN_USER_URL": f"http://127.0.0.1:{PORT + 1}/",
                "RAGON_WEB_SIGNIN_DIR": str(creds),
                "RAGON_WEB_SIGNIN_ENGINE": engine,
                "RAGON_WEB_SIGNIN_VIEWPORT": viewport,
            }
            env.pop("RAGON_WEB_SIGNIN_PENDING", None)
            command = ["npx", "playwright", "test", "-c", "e2e/playwright.config.ts", "web-signin.e2e.ts"]
            if args.grep:
                command += ["-g", args.grep]
            done = subprocess.run(command, cwd=args.electron, env=env, text=True, capture_output=True)
            (base / f"{surface.replace(':', '-')}.log").write_text(done.stdout + done.stderr)
            tail = [line for line in done.stdout.splitlines() if line.strip()]
            print(f"== {surface}: exit {done.returncode} (full log {base}/{surface.replace(':', '-')}.log)")
            print("\n".join(tail[-40:]))
            failed += done.returncode != 0
    finally:
        for node in nodes:
            node.kill()
            node.wait()
        httpd.shutdown()
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
