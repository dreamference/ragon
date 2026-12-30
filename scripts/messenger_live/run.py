"""The live messenger suite: linking the harness's devices, and the run (see run.sh).

    run.py link-telegram --qr PNG     link TDLib to the owner's Telegram (QR, once)
    run.py link-telegram --qr - --password-at-terminal
                                      the same at the owner's terminal, for an account with a
                                      cloud password (asked there, never kept)
    run.py link-signal --qr PNG       link signal-cli to the owner's Signal (QR, once)
    run.py run [--only telegram|signal] [--take-over] [--signal-night-queue] [--notify]
    run.py install-timer              the nightly user timer (18:00 UTC) and the after-merge one
    run.py after-merge                run the suite when origin/main changed the bridges and the
                                      installed `ragon` has the change (the quarter-hourly timer)

`run` writes `<stamp>.json` and `<stamp>.md` (and `latest.*`) under
`~/.cache/dreamference/messenger-live/reports/` and exits 0 when every bridge check passed, 1 when
one failed, 3 when a messenger needs the owner (a lost session: re-link). With `--notify`, a
non-zero exit sends one line through `~/.local/bin/owner-notify`. A bridge failure also writes the
release marker `~/.local/share/dreamference/messenger-live/blocking`; the next green run removes it.
"""

from __future__ import annotations

import argparse
import getpass
import os
import signal
import subprocess
import sys
import time
from pathlib import Path
from typing import Final

sys.path.insert(0, str(Path(__file__).resolve().parent))

from mlive import (
    bridge,
    gate,
    pairing,
    paths,
    release,
    report,
    signal_device,
    signal_suite,
    telegram_account,
    telegram_suite,
)

NOTIFY = Path.home() / ".local" / "bin" / "owner-notify"
UNIT = "ragon-messenger-live"
AFTER_MERGE = f"{UNIT}-after-merge"
# The subcommands (see main()).
LINK_TELEGRAM = "link-telegram"
LINK_SIGNAL = "link-signal"
INSTALL_TIMER = "install-timer"
AFTER_MERGE_COMMAND = "after-merge"
# What gate.update_marker() answers when the release marker did not change.
MARKER_KEPT = "kept"
# The `source` of installed_build() when the latest release is installed and tested.
SOURCE_RELEASE: Final = "release"
# The build given with `run --ragon PATH`.
SOURCE_GIVEN: Final = "given"


def _say(text: str) -> None:
    """Writes one line to the terminal or the unit's journal, at once."""
    sys.stdout.write(text + "\n")
    sys.stdout.flush()


def unit_files(run_sh: Path, when: str = "18:00") -> dict[str, str]:
    """The user units: the suite's service and timer, and the after-merge check's pair.

    The suite's oneshot service runs nightly by its timer (`when` is UTC); the after-merge check's
    service runs from its quarter-hourly timer and starts the suite's service.
    """
    service = f"""[Unit]
Description=Ragon's live messenger test (Telegram and Signal; scripts/messenger_live)
After=network-online.target

[Service]
Type=oneshot
ExecStart={run_sh} --notify
TimeoutStartSec=90min
MemoryMax=6G
Nice=10
"""
    timer = f"""[Unit]
Description=Ragon's live messenger test, nightly at {when} UTC (before Night Shift)

[Timer]
OnCalendar=*-*-* {when}:00 UTC
Persistent=false
RandomizedDelaySec=120

[Install]
WantedBy=timers.target
"""
    check = f"""[Unit]
Description=Ragon's live messenger test after a merge that touches the bridges

[Service]
Type=oneshot
ExecStart=/usr/bin/python3 -I {run_sh.parent / "run.py"} after-merge
TimeoutStartSec=100min
Nice=10
"""
    check_timer = """[Unit]
Description=Ragon's live messenger test after a merge, checked every quarter hour

[Timer]
OnCalendar=*:0/15
Persistent=false

[Install]
WantedBy=timers.target
"""
    return {
        f"{UNIT}.service": service,
        f"{UNIT}.timer": timer,
        f"{AFTER_MERGE}.service": check,
        f"{AFTER_MERGE}.timer": check_timer,
    }


def install_timer() -> int:
    """Writes and enables the user timers, pointing at this checkout's run.sh and run.py."""
    folder = Path.home() / ".config" / "systemd" / "user"
    folder.mkdir(parents=True, exist_ok=True)
    for name, text in unit_files(Path(__file__).resolve().parent / "run.sh").items():
        (folder / name).write_text(text)
    subprocess.run(["systemctl", "--user", "daemon-reload"], check=True)
    for unit in (UNIT, AFTER_MERGE):
        subprocess.run(["systemctl", "--user", "enable", "--now", f"{unit}.timer"], check=True)
    _say(f"✅ {UNIT}.timer: nightly at 18:00 UTC; {AFTER_MERGE}.timer: every quarter hour")
    return 0


def start_suite_unit() -> int:
    """Starts the suite's service and waits for it (systemd never runs it twice at once)."""
    done = subprocess.run(["systemctl", "--user", "start", f"{UNIT}.service"], check=False)
    return done.returncode


def after_merge() -> int:
    """The after-merge check, against the checkout this script lives in."""
    repo = Path(__file__).resolve().parents[2]
    return gate.AfterMerge(repo).check(start_suite_unit)


def tested_build(cache: Path) -> dict[str, str]:
    """Chooses and describes the build the run tests, and points the bridge at it.

    The latest published release is installed into the suite's own prefix. The machine's install is
    tested only when the after-merge check asked for it (it has matched that install to the merge),
    or, said so in 'Tested:', when the release could not be installed.
    """
    flag = gate.state_dir() / release.USE_INSTALLED
    if flag.exists():
        flag.unlink(missing_ok=True)
        return installed_build("installed (matched to the merge)")
    try:
        made = release.install_latest(cache, Path(__file__).resolve().parents[2] / "install.sh")
    except (OSError, RuntimeError, subprocess.SubprocessError) as err:
        _say(f"⚠️ the latest release could not be installed ({err}); testing the installed build")
        return installed_build("installed (release install failed)")
    bridge.RAGON = made.ragon
    build = installed_build("release")
    build["release"] = made.tag
    return build


def installed_build(source: str) -> dict[str, str]:
    """What the run tests: the version of `bridge.RAGON`, where it came from, its build key if any."""
    build = {"source": source}
    if source not in (SOURCE_RELEASE, SOURCE_GIVEN):
        build["build-key"] = gate.installed_stamp() or "none"
    try:
        version = subprocess.run(
            [str(bridge.RAGON), "--version"], capture_output=True, text=True, timeout=30
        )
        build["ragon"] = version.stdout.strip() or "unknown"
    except (OSError, subprocess.SubprocessError):
        build["ragon"] = "not installed"
    return build


def link_telegram(qr: Path, minutes: float, password_at_terminal: bool) -> int:
    """Links the harness's TDLib device to the owner's account through a QR code PNG (or `-`)."""
    ask = None
    if password_at_terminal:
        if not sys.stdin.isatty():
            _say("❌ --password-at-terminal asks at a terminal; run it in one")
            return 2

        def ask(hint: str) -> str:
            shown = f" (hint: {hint})" if hint else ""
            return getpass.getpass(f"Telegram cloud password{shown}; not shown, not kept: ")

    try:
        client, _me = telegram_account.open_session(qr, minutes * 60, ask)
    except telegram_account.NeedsOwner as err:
        _say(f"❌ {err}")
        return 2
    client.close()
    _say("✅ Telegram: the harness's device is linked")
    return 0


def link_signal(qr: Path, minutes: float) -> int:
    """Links the harness's signal-cli device to the owner's account through a QR code PNG."""
    data = paths.private_dir(paths.signal_dir())
    if signal_device.own_number(data):
        _say("✅ Signal: the harness's device is already linked")
        return 0
    try:
        signal_device.link(data, qr, minutes)
    except telegram_account.NeedsOwner as err:
        _say(f"❌ {err}")
        return 2
    _say("✅ Signal: the harness's device is linked")
    return 0


def pair_sender(
    scratch: bridge.ScratchBridge,
    suite: telegram_suite.TelegramSuite,
    user_id: int,
    username: str | None = None,
) -> None:
    """Pairs the test account to a node user when the bridge holds no binding for it.

    Raises:
        telegram_account.NeedsOwner: A prerequisite of the pairing is missing; the message is the
            owner's one step, and the run reports Telegram as blocked, not as a bridge failure.
    """
    if pairing.is_bound(scratch.codex_home, "telegram", user_id, username):
        return
    started = time.monotonic()

    def confirmed(seconds: float) -> bool:
        return pairing.wait_for(
            lambda: any(
                pairing.CONFIRMATION in m.text for m in suite.tracker.bot_messages(None, started)
            ),
            seconds,
            suite.tracker.pump,
        )

    try:
        pairing.pair(
            bridge.RAGON,
            scratch.env,
            "telegram",
            lambda code: suite.driver.send_text(code),
            confirmed,
            has_service_key=bool(scratch.service_key),
        )
    except pairing.Unpairable as err:
        raise telegram_account.NeedsOwner(str(err)) from err


def run_telegram(
    run: report.Run, cache: Path, take_over: bool, log: Path, debug: Path | None
) -> None:
    """The Telegram half: the owner's device, the scratch bridge, the checks."""
    try:
        client, me = telegram_account.open_session(None, 120)
    except telegram_account.NeedsOwner as err:
        run.blocked["telegram"] = str(err)
        return
    scratch = bridge.ScratchBridge(log)
    try:
        others = bridge.bridges_with_token(scratch.token, scratch.home)
        if others and take_over:
            for pid in others:
                os.kill(pid, signal.SIGTERM)
            time.sleep(3)
        sender_id = int(me["id"])
        scratch.prepare(sender_id)
        try:
            test_user = pairing.prepare_home(
                bridge.RAGON,
                scratch.codex_home,
                scratch.env,
                "telegram",
                sender_id,
                has_service_key=bool(scratch.service_key),
            )
        except pairing.Unpairable as err:
            raise telegram_account.NeedsOwner(str(err)) from err
        username = scratch.start()
        chat = telegram_account.BotChat(client, username)
        suite = telegram_suite.TelegramSuite(
            client, chat.chat_id, chat.bot_user_id, scratch.sessions(), cache, run
        )
        try:
            pair_sender(scratch, suite, sender_id, test_user)
            suite.run_all()
        finally:
            if debug is not None:
                suite.dump(debug)
    except telegram_account.NeedsOwner as err:
        run.blocked["telegram"] = str(err)
    except Exception as err:  # noqa: BLE001 (reported as the run's failure)
        run.add(
            report.Result(
                "telegram", "setup", "bridge", "fail", None, None, f"{type(err).__name__}: {err}"
            )
        )
    finally:
        scratch.stop()
        client.close()


def run_signal(run: report.Run, cache: Path, queue_night: bool, debug: Path | None) -> None:
    """The Signal half: the harness's device writes Note to Self to the owner's live bridge."""
    data = paths.signal_dir()
    number = signal_device.own_number(data) if data.exists() else None
    if not number:
        run.blocked["signal"] = "owner re-link needed: the harness's Signal device is not linked"
        return
    rpc = signal_suite.SignalRpc(data, number, debug)
    try:
        signal_suite.SignalSuite(
            rpc, Path.home() / ".ragon" / "sessions", cache, run, queue_night
        ).run_all()
    except Exception as err:  # noqa: BLE001 (reported as the run's failure)
        run.add(
            report.Result(
                "signal", "setup", "bridge", "fail", None, None, f"{type(err).__name__}: {err}"
            )
        )
    finally:
        rpc.close()


def notify(run: report.Run, md: Path) -> None:
    """Tells the owner about a failed or blocked run, in one line."""
    if not NOTIFY.exists():
        return
    alerts = run.alerts()
    if alerts:
        names = ", ".join(f"{r.messenger}: {r.check}" for r in alerts[:4])
        text = (
            f"Live messenger test: {len(alerts)} bridge check(s) failed ({names}); "
            f"patch releases blocked ({gate.marker_path()}). Report: {md}"
        )
    else:
        text = "Live messenger test: " + "; ".join(
            f"{m}: {why}" for m, why in sorted(run.blocked.items())
        )
    subprocess.run([str(NOTIFY), text], check=False, timeout=60)


def given_build(ragon: Path) -> dict[str, str]:
    """Points the bridge at a build given on the command line (a local build in a scratch prefix)."""
    bridge.RAGON = ragon.resolve()
    return installed_build(SOURCE_GIVEN)


def run_suite(
    only: str | None,
    take_over: bool,
    queue_night: bool,
    send_notice: bool,
    debug: bool,
    ragon: Path | None = None,
) -> int:
    """Runs the chosen messengers' checks and writes the reports.

    With `ragon`, that binary is tested and the release marker is left as it is: a local build
    says nothing about a release.
    """
    # The last run's kept replies go first: any set-up below may stop this run.
    (paths.telegram_dir() / telegram_suite.REPLIES_FILE).unlink(missing_ok=True)
    cache = paths.private_dir(paths.cache_dir())
    reports = paths.private_dir(cache / "reports")
    run = report.Run(build=given_build(ragon) if ragon else tested_build(cache))
    stamp = time.strftime("%Y%m%dT%H%M%SZ", time.gmtime(run.started))
    if only in (None, "telegram"):
        run_telegram(
            run,
            cache,
            take_over,
            reports / f"{stamp}-bridge.log",
            (paths.telegram_dir() / f"{stamp}-telegram.json") if debug else None,
        )
    if only in (None, "signal"):
        run_signal(
            run,
            cache,
            queue_night,
            (paths.signal_dir() / f"{stamp}-signal.jsonl") if debug else None,
        )
    json_path, md_path = report.write(run, reports)
    _say(md_path.read_text())
    _say(f"Reports: {json_path} {md_path}")
    code = run.exit_code()
    failed = [f"{r.messenger}: {r.check}" for r in run.alerts()]
    marker = MARKER_KEPT if ragon else gate.update_marker(code, md_path, failed, run.build)
    if marker != MARKER_KEPT:
        _say(f"Release marker {gate.marker_path()}: {marker}")
    if send_notice and code != 0:
        notify(run, md_path)
    return code


def main() -> int:
    """Parses the command line and runs the chosen step."""
    parser = argparse.ArgumentParser(description="The live messenger suite (Telegram and Signal).")
    sub = parser.add_subparsers(dest="command", required=True)
    for name in (LINK_TELEGRAM, LINK_SIGNAL):
        link = sub.add_parser(
            name, help=f"link the harness's device ({name.split('-')[1]}) by QR code"
        )
        link.add_argument("--qr", type=Path, required=True)
        link.add_argument("--minutes", type=float, default=30)
        if name == LINK_TELEGRAM:
            link.add_argument(
                "--password-at-terminal",
                action="store_true",
                help="ask for the account's cloud password here (never kept); `--qr -` draws the code here",
            )
    go = sub.add_parser("run", help="run the suite and write the reports")
    go.add_argument("--only", choices=("telegram", "signal"))
    go.add_argument(
        "--take-over", action="store_true", help="stop another bridge answering as the test bot"
    )
    go.add_argument(
        "--signal-night-queue",
        action="store_true",
        help="let Signal's /night add really queue (the owner's queue)",
    )
    go.add_argument(
        "--notify",
        action="store_true",
        help="tell the owner through owner-notify when the run is not green",
    )
    go.add_argument(
        "--debug",
        action="store_true",
        help="keep the messages the harness saw, 0600 in its private state folders",
    )
    go.add_argument(
        "--ragon",
        type=Path,
        help="test this ragon binary instead of the latest release; the release marker is left alone",
    )
    sub.add_parser(
        INSTALL_TIMER, help="install the nightly user timer (18:00 UTC) and the after-merge one"
    )
    sub.add_parser(
        AFTER_MERGE_COMMAND,
        help="run the suite if origin/main changed the bridges and it is installed",
    )
    args = parser.parse_args()
    if args.command == INSTALL_TIMER:
        return install_timer()
    if args.command == AFTER_MERGE_COMMAND:
        return after_merge()
    if args.command == LINK_TELEGRAM:
        return link_telegram(args.qr, args.minutes, args.password_at_terminal)
    if args.command == LINK_SIGNAL:
        return link_signal(args.qr, args.minutes)
    return run_suite(
        args.only, args.take_over, args.signal_night_queue, args.notify, args.debug, args.ragon
    )


if __name__ == "__main__":
    sys.exit(main())
