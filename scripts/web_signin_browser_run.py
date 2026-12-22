#!/usr/bin/env python3
"""Run the browser sign-in spec (desktop/electron/e2e/web-signin.e2e.ts) for real, in every engine.

Starts the REAL accounts service in this process (own store, loopback port), creates a throwaway admin
and a user account for each surface, starts the built `signin_node` example (the real web router; see
tests/test_web_signin_real.py) on a loopback port with a scratch home, then runs the Playwright spec
once per surface: chromium, firefox, webkit and the phone viewport (chromium and webkit).

  web_signin_browser_run.py --node <signin_node> --electron <desktop/electron> [--surfaces chromium,firefox,...]

Exit 0 only when every selected surface ran and passed without skips.
Never touches the installed ragon or ports 3100, 8000, 18000.
"""

import argparse
import json
import os
import subprocess
import sys
import tempfile
import threading
from contextlib import ExitStack
from pathlib import Path
from typing import Final

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import AccountsStore

PORT: Final = 38213
SURFACES: Final = ("chromium", "firefox", "webkit", "chromium:phone", "webkit:phone")
# This journey needs a running app-server and belongs to the real-node release check.
APP_SERVER_JOURNEY: Final = "2b: the account menu shows the signed-in name"


def run_surface(args: argparse.Namespace, surface: str) -> bool:
    """Run one browser against fresh accounts and two disposable loopback nodes."""
    engine, _, viewport = surface.partition(":")
    with (
        tempfile.TemporaryDirectory(prefix="web-signin-browser-") as directory,
        ExitStack() as cleanup,
    ):
        base = Path(directory)
        store = AccountsStore(base / "accounts.db", "node-a", audit_sink=lambda _line: None)
        httpd = cleanup.enter_context(AccountsService.server(AccountsService.build(store), 0))
        threading.Thread(target=httpd.serve_forever, daemon=True).start()
        cleanup.callback(httpd.shutdown)
        creds = base / "creds"
        creds.mkdir(mode=0o700)
        passwords = []
        urls = []
        for port, kind in enumerate(("admin", "user"), PORT):
            # The first account is admin, and the next is a user. Each owns its own node.
            name, password = f"t-e2e-{kind}", "t-" + os.urandom(9).hex()
            account = store.create_user(name, password)
            if account["role"] != kind:
                raise RuntimeError(f"Could not create fixture with role {kind}")
            passwords.append(password)
            (creds / f"{kind}-user").write_text(name + "\n")
            (creds / f"{kind}-pass").write_text(password + "\n")
            node_dir = base / kind
            served = node_dir / "home" / "web"
            served.mkdir(parents=True)
            (served / "served-account.json").write_text(
                json.dumps({"user_id": account["user_id"], "username": name})
            )
            node = cleanup.enter_context(
                subprocess.Popen(
                    [args.node, str(port), f"127.0.0.1:{httpd.server_address[1]}", str(node_dir)],
                    stdout=subprocess.PIPE,
                    stderr=subprocess.DEVNULL,
                    text=True,
                )
            )
            cleanup.callback(node.kill)
            if node.stdout is None or not node.stdout.readline().startswith("listening"):
                raise RuntimeError(f"{kind} fixture node did not start")
            urls.append(f"http://127.0.0.1:{port}/")

        report = base / "playwright.json"
        env = {
            **os.environ,
            "RAGON_WEB_SIGNIN_URL": urls[0],
            "RAGON_WEB_SIGNIN_USER_URL": urls[1],
            "RAGON_WEB_SIGNIN_DIR": str(creds),
            "RAGON_WEB_SIGNIN_ENGINE": engine,
            "RAGON_WEB_SIGNIN_VIEWPORT": viewport,
            "PLAYWRIGHT_JSON_OUTPUT_FILE": str(report),
        }
        env.pop("RAGON_WEB_SIGNIN_PENDING", None)
        command = [
            "npx",
            "--no-install",
            "playwright",
            "test",
            "-c",
            "e2e/playwright.config.ts",
            "web-signin.e2e.ts",
            "--grep-invert",
            APP_SERVER_JOURNEY,
            "--reporter=list,json",
        ]
        if args.grep:
            command += ["--grep", args.grep]
        done = subprocess.run(
            command, cwd=args.electron, env=env, text=True, capture_output=True, check=False
        )
        output = done.stdout + done.stderr
        for password in passwords:
            output = output.replace(password, "[redacted]")
        lines = [line for line in output.splitlines() if line.strip()]
        sys.stdout.write(f"== {surface}: Playwright exit {done.returncode}\n")
        sys.stdout.write("\n".join(lines[-40:]) + "\n")
        sys.stdout.flush()
        if done.returncode:
            return False
        try:
            stats = json.loads(report.read_text())["stats"]
            passed = stats["expected"] > 0 and all(
                stats[key] == 0 for key in ("skipped", "unexpected", "flaky")
            )
        except (OSError, ValueError, KeyError, TypeError):
            sys.stderr.write(f"{surface}: missing or invalid Playwright results\n")
            return False
        if not passed:
            sys.stderr.write(
                f"{surface}: expected a nonempty run with no skips, failures or flaky results\n"
            )
        return passed


def main() -> int:
    """Run all five surfaces unless a local diagnostic selects a subset."""
    parser = argparse.ArgumentParser()
    parser.add_argument("--node", required=True, type=Path)
    parser.add_argument("--electron", required=True, type=Path)
    parser.add_argument("--surfaces", default=",".join(SURFACES))
    parser.add_argument("--grep", default="")
    args = parser.parse_args()
    surfaces = args.surfaces.split(",")
    if any(surface not in SURFACES for surface in surfaces):
        parser.error("--surfaces must contain only " + ", ".join(SURFACES))
    results = [run_surface(args, surface) for surface in surfaces]
    return 0 if all(results) else 1


if __name__ == "__main__":
    sys.exit(main())
