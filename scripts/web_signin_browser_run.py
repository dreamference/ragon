#!/usr/bin/env python3
"""Run the browser sign-in spec (desktop/electron/e2e/web-signin.e2e.ts) for real, in every engine.

Starts the REAL accounts service in this process (own store, loopback port), creates disposable accounts
for each journey, starts one real `signin_node` per account on a loopback port with a scratch home,
then runs the Playwright spec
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
from contextlib import ExitStack, closing
from pathlib import Path
from typing import Any, Final

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from dreamference.accounts.accounts_jwt import AccountsJwt
from dreamference.accounts.accounts_oauth import AccountsOauth
from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import AccountsStore

ADMIN: Final = "admin"
USER: Final = "user"
RESET: Final = "reset"
REMOVED: Final = "removed"
DEMOTED: Final = "demoted"
FIXTURES: Final = (ADMIN, USER, RESET, REMOVED, DEMOTED)
CREDS_DIR: Final = "creds"
REMOVE: Final = "remove"
DEMOTE: Final = "demote"
PLAYWRIGHT_EXPECTED: Final = "expected"
MAX_PORT: Final = 65535
ACCOUNT_CASES: Final = frozenset(f"account: {kind}" for kind in FIXTURES[2:])
SURFACES: Final = ("chromium", "firefox", "webkit", "chromium:phone", "webkit:phone")
# This journey needs a running app-server and belongs to the real-node release check.
APP_SERVER_JOURNEY: Final = "2b: the account menu shows the signed-in name"


def fixture_action(action: str) -> None:
    """Change one named fixture from the private credentials directory."""
    creds = Path.cwd()
    database = creds.parent / "accounts.db"
    if (
        creds.name != CREDS_DIR
        or not creds.parent.name.startswith("web-signin-browser-")
        or not database.is_file()
    ):
        raise RuntimeError("Account changes require a disposable sign-in fixture")
    kind = {REMOVE: REMOVED, DEMOTE: DEMOTED}[action]
    name = (creds / f"{kind}-user").read_text().strip()
    store = AccountsStore(database, "node-a", audit_sink=lambda _line: None)
    with closing(store.db):
        if action == REMOVE:
            store.remove_user(name)
        else:
            store.set_role(name, USER)


def start_fixture(
    node: Path,
    node_dir: Path,
    account: dict[str, Any],
    accounts_port: int,
    cleanup: ExitStack,
) -> str:
    """Start the account's loopback router on an ephemeral port."""
    served = node_dir / "home" / "web"
    served.mkdir(parents=True)
    (served / "served-account.json").write_text(
        json.dumps({"user_id": account["user_id"], "username": account["username"]})
    )
    process = cleanup.enter_context(
        subprocess.Popen(
            [node, "0", f"127.0.0.1:{accounts_port}", str(node_dir)],
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
            env={**os.environ, "HOME": str(node_dir / "home")},
        )
    )
    cleanup.callback(process.kill)
    _, marker, port = (
        (process.stdout.readline() if process.stdout else "")
        .strip()
        .partition("listening 127.0.0.1:")
    )
    if not marker or not port.isdecimal() or not 0 < int(port) <= MAX_PORT:
        raise RuntimeError(f"{node_dir.name} fixture node did not report a loopback port")
    return f"http://127.0.0.1:{port}/"


def account_cases_passed(report: dict[str, Any]) -> bool:
    """Check that the required account journeys were collected and passed."""
    suites = list(report["suites"])
    passed = set()
    while suites:
        suite = suites.pop()
        suites.extend(suite.get("suites", []))
        for spec in suite.get("specs", []):
            if (
                spec["ok"]
                and spec["tests"]
                and all(test["status"] == PLAYWRIGHT_EXPECTED for test in spec["tests"])
            ):
                passed.add(spec["title"].partition(" — ")[0])
    return passed >= ACCOUNT_CASES


def check_report(report: Path, surface: str, *, require_accounts: bool) -> bool:
    """Reject missing, incomplete or non-passing Playwright reports."""
    try:
        result = json.loads(report.read_text())
        stats = result["stats"]
        passed = stats["expected"] > 0 and all(
            stats[key] == 0 for key in ("skipped", "unexpected", "flaky")
        )
    except (OSError, ValueError, KeyError, TypeError):
        sys.stderr.write(f"{surface}: missing or invalid Playwright results\n")
        return False
    if require_accounts:
        try:
            complete = account_cases_passed(result)
        except (KeyError, TypeError, AttributeError):
            complete = False
        if not complete:
            sys.stderr.write(f"{surface}: required account journeys missing or failed\n")
            return False
    if not passed:
        sys.stderr.write(
            f"{surface}: expected a nonempty run with no skips, failures or flaky results\n"
        )
    return passed


def run_surface(args: argparse.Namespace, surface: str) -> bool:
    """Run one browser against fresh accounts and disposable loopback nodes."""
    engine, _, viewport = surface.partition(":")
    with (
        tempfile.TemporaryDirectory(prefix="web-signin-browser-") as directory,
        ExitStack() as cleanup,
    ):
        base = Path(directory)
        store = AccountsStore(base / "accounts.db", "node-a", audit_sink=lambda _line: None)
        cleanup.enter_context(closing(store.db))
        signer = AccountsJwt(
            base / "signing-key.pem", AccountsService.issuer("node-a"), "", "node-a"
        )
        httpd = cleanup.enter_context(AccountsService.server(AccountsOauth(store, signer), 0))
        creds = base / CREDS_DIR
        creds.mkdir(mode=0o700)
        passwords: list[str] = []
        urls = {}
        for kind in FIXTURES:
            name, password = f"t-e2e-{kind}", "t-" + os.urandom(9).hex()
            account = store.create_user(name, password)
            if account["role"] != (ADMIN if kind == ADMIN else USER):
                raise RuntimeError(f"Unexpected initial role for {kind} fixture")
            if kind == DEMOTED:
                store.set_role(name, ADMIN)
            if kind == RESET:
                password = store.reset_password(name)
                replacement = "t-" + os.urandom(9).hex()
                passwords.append(replacement)
                (creds / "reset-new-pass").write_text(replacement + "\n")
            passwords.append(password)
            (creds / f"{kind}-user").write_text(name + "\n")
            (creds / f"{kind}-pass").write_text(password + "\n")
            urls[kind] = start_fixture(
                args.node, base / kind, account, httpd.server_address[1], cleanup
            )
        for kind in FIXTURES[2:]:
            (creds / f"{kind}-url").write_text(urls[kind] + "\n")
        threading.Thread(target=httpd.serve_forever, daemon=True).start()
        cleanup.callback(httpd.shutdown)

        report = base / "playwright.json"
        env = {
            **os.environ,
            "RAGON_WEB_SIGNIN_URL": urls[ADMIN],
            "RAGON_WEB_SIGNIN_USER_URL": urls[USER],
            "RAGON_WEB_SIGNIN_DIR": str(creds),
            "RAGON_WEB_SIGNIN_FIXTURE_COMMAND": json.dumps(
                [sys.executable, str(Path(__file__).resolve()), "--fixture-action"]
            ),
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
        return check_report(report, surface, require_accounts=not args.grep)


def main() -> int:
    """Run all five surfaces unless a local diagnostic selects a subset."""
    if sys.argv[1:2] == ["--fixture-action"]:
        action = argparse.ArgumentParser()
        action.add_argument("--fixture-action", choices=(REMOVE, DEMOTE), required=True)
        fixture_action(action.parse_args().fixture_action)
        return 0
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
