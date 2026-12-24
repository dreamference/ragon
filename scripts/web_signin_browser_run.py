#!/usr/bin/env python3
"""Run the browser sign-in spec (desktop/electron/e2e/web-signin.e2e.ts) for real, in every engine.

Starts the REAL accounts service in this process (own store, loopback port), creates disposable accounts
for each journey, starts one real `signin_node` per account on a loopback port with a scratch home and
the built `ragon` as its agent (the page of a signed-in person opens only once that answers), then runs
the Playwright spec once per surface: chromium, firefox, webkit and the phone viewport (chromium and webkit).

  web_signin_browser_run.py --node <signin_node> --ragon <the built ragon> --electron <desktop/electron>
                            [--surfaces chromium,firefox,...]

Exit 0 only when every selected surface ran and passed without skips.
Never touches the installed ragon or ports 3100, 8000, 18000.
"""

import argparse
import json
import os
import signal
import subprocess
import sys
import tempfile
import threading
from contextlib import ExitStack, closing
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Final

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from dreamference.accounts.accounts_jwt import AccountsJwt
from dreamference.accounts.accounts_oauth import AccountsOauth
from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.link_or_copy import link_or_copy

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
MODELS: Final = "/v1/models"
NODE_RAGON: Final = "no-ragon"  # the name `Config::for_test` gives a node's ragon
# This journey needs a node whose agent is signed in and belongs to the real-node release check.
SIGNED_IN_AGENT_JOURNEY: Final = "2b: the account menu shows the signed-in name"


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


class OneModel(BaseHTTPRequestHandler):
    """The model server a node's `ragon` waits for: it lists one model, and answers no question."""

    def do_GET(self) -> None:
        """`GET /v1/models`; anything else is unknown."""
        if self.path != MODELS:
            self.send_error(404)
            return
        body = json.dumps(
            {"object": "list", "data": [{"id": "stub-model", "object": "model"}]}
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_: object) -> None:
        """Quiet: the run prints only the spec's results."""


def node_env(scratch: Path, ragon: Path, model_port: int) -> dict[str, str]:
    """The environment of one node: `ragon` where the example looks for it, with a home of its own."""
    link_or_copy(scratch / NODE_RAGON, ragon.resolve(strict=True))
    home = str(scratch / "home")
    kept = {name: os.environ[name] for name in ("PATH", "LANG", "TMPDIR") if name in os.environ}
    return {
        **kept,
        "HOME": home,
        "CODEX_HOME": home,
        "DREAMFERENCE_VLLM_HOST": f"127.0.0.1:{model_port}",
    }


def end_node(process: subprocess.Popen) -> None:
    """End the node with the agent it started, which outlives a kill of the node alone."""
    os.killpg(process.pid, signal.SIGKILL)


def start_fixture(
    node: Path,
    node_dir: Path,
    account: dict[str, Any],
    accounts_port: int,
    env: dict[str, str],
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
            env=env,
            start_new_session=True,
        )
    )
    cleanup.callback(end_node, process)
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
        model = cleanup.enter_context(ThreadingHTTPServer(("127.0.0.1", 0), OneModel))
        threading.Thread(target=model.serve_forever, daemon=True).start()
        cleanup.callback(model.shutdown)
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
            (base / kind).mkdir()
            env = node_env(base / kind, args.ragon, model.server_address[1])
            urls[kind] = start_fixture(
                args.node, base / kind, account, httpd.server_address[1], env, cleanup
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
            SIGNED_IN_AGENT_JOURNEY,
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
    parser.add_argument("--ragon", required=True, type=Path)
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
