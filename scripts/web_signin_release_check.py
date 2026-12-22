"""Release check: a person signs in through the web page of a real node and sees Admin.

This is the check that would have caught 0.9.10.1, whose page could not sign an account in while
every unit test passed. A release job runs it on a SPARE node with a TEST account (made by
`ragon-admin node user add`, role admin; never a person's account, never created here):

    python3 -I scripts/web_signin_release_check.py --url https://<node name>:3100/ --creds <folder>

`<folder>` holds `admin-user` and `admin-pass`, optionally `user-user` and `user-pass`
of a user-role test account. The check requires a private folder (mode 700) on POSIX. On Windows
it checks that the required files exist. Restrict access with the folder's Windows ACL before
running the check. The passwords stay in those files: the browser spec reads them there,
and nothing here prints or passes one on a command line or in the environment. The spec is
desktop/electron/e2e/web-signin.e2e.ts, run headless (xvfb-run when there is no display). Exit 0
only when every test held.
"""

import argparse
import os
import shutil
import stat
import subprocess
import sys
from pathlib import Path
from urllib.parse import urlsplit

SPEC = "web-signin.e2e.ts"
CONFIG = "e2e/playwright.config.ts"
TIMEOUT_S = 900


def refusal(url: str, creds: Path) -> str | None:
    """Why this run must not start, None when it may."""
    try:
        parts = urlsplit(url)
        host = parts.hostname
        parts.port  # noqa: B018 - raises ValueError on a bad port
    except ValueError:
        return "the page address cannot be read"
    if parts.username is not None or parts.password is not None or "@" in parts.netloc:
        return "the page address must not carry a user name or password"
    loopback = parts.scheme == "http" and host in ("127.0.0.1", "localhost")
    if not (host and (parts.scheme == "https" or loopback)):
        return "the page must be https, or a loopback address"
    if not (creds / "admin-user").is_file() or not (creds / "admin-pass").is_file():
        return "the folder has no admin-user and admin-pass"
    if os.name != "nt" and creds.stat().st_mode & (stat.S_IRWXG | stat.S_IRWXO):
        return "the credentials folder must be mode 700"
    return None


def command(desktop: Path, display: bool) -> list[str]:
    """The Playwright run: the one spec, headless."""
    run = ["npx", "playwright", "test", "-c", CONFIG, SPEC]
    return run if display or shutil.which("xvfb-run") is None else ["xvfb-run", "-a", *run]


def environment(url: str, creds: Path, base: dict[str, str]) -> dict[str, str]:
    """The environment for the spec: the page and the folder, never a password."""
    return {**base, "RAGON_WEB_SIGNIN_URL": url, "RAGON_WEB_SIGNIN_DIR": str(creds)}


def main(argv: list[str]) -> int:
    """Runs the check; the exit code is 2 when it must not start, else the spec's."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--url", required=True)
    parser.add_argument("--creds", required=True, type=Path)
    parser.add_argument(
        "--desktop",
        type=Path,
        default=Path(__file__).resolve().parent.parent / "desktop" / "electron",
    )
    args = parser.parse_args(argv)
    why = refusal(args.url, args.creds)
    if why:
        sys.stderr.write(f"web sign-in check not run: {why}\n")
        return 2
    try:
        done = subprocess.run(
            command(args.desktop, bool(os.environ.get("DISPLAY"))),
            cwd=args.desktop,
            env=environment(args.url, args.creds, dict(os.environ)),
            timeout=TIMEOUT_S,
            check=False,
        )
    except subprocess.TimeoutExpired:
        sys.stdout.write(f"web sign-in check: FAILED (timed out after {TIMEOUT_S} s)\n")
        return 1
    sys.stdout.write(
        "web sign-in check: "
        + ("passed" if done.returncode == 0 else f"FAILED ({done.returncode})")
        + "\n"
    )
    return done.returncode


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
