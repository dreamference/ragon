"""Read certificate status and run scheduled renewal and expiry notices (PW3)."""

import re
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Final

from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_certificate import PublicWebCertificate
from dreamference.remote.remote_public_web_launchd import SLEEP_NOTE, PublicWebLaunchd
from dreamference.remote.remote_public_web_notice import PublicWebNotice
from dreamference.remote.remote_public_web_settings import PublicWebSettings
from dreamference.remote.remote_public_web_store import PublicWebStore
from dreamference.remote.remote_public_web_switch import PublicWebSwitch
from dreamference.remote.remote_public_web_timer import PublicWebTimer

EXIT_OK: Final[int] = 0
EXIT_FAILED: Final[int] = 1
# The web server's access log of the internet page (`public_log::FOLDER`).
ACCESS_LOG: Final[str] = "~/.local/state/dreamference/web-public"
# Its files, one a UTC day and older cuts of it, and how long they are kept (`public_log::KEPT_DAYS`).
ACCESS_LOG_FILE: Final[re.Pattern[str]] = re.compile(r"access-(\d{4}-\d\d-\d\d)\.log(?:\.(\d+))?")
ACCESS_LOG_DAYS: Final[int] = 30
OUTCOME_FAILED: Final[str] = "failed"


class PublicWebAdmin:
    """The commands, on injected collaborators (the tests replace all of them)."""

    def __init__(
        self,
        certificate: PublicWebCertificate | None = None,
        settings: PublicWebSettings | None = None,
        notice: PublicWebNotice | None = None,
        timer: type[PublicWebTimer] = PublicWebTimer,
        switch: PublicWebSwitch | None = None,
    ) -> None:
        """Takes the node's real folders and the real ACME transport when none are given."""
        self.certificate = certificate or PublicWebCertificate(PublicWebStore())
        self.settings = settings or PublicWebSettings()
        self.notice = notice or PublicWebNotice()
        self.timer = timer
        self.switch = switch or PublicWebSwitch(self.settings)

    def _current(self) -> tuple[str, bool] | None:
        """The recorded name and authority; None (and a sentence) when off or the file is unusable."""
        try:
            return self.settings.read()
        except PublicRouteError as error:
            print(f"The public page is off: {error}")
            return None

    def status(self) -> int:
        """Prints the lines of the page's certificate, "expired" first, then the setting and the timer."""
        if self.switch.close_if_airgapped():
            return EXIT_OK
        current = self._current()
        if current is None:
            if self.switch.tunnel.enabled():
                print(
                    "The route's tunnel is still installed and may run: "
                    "`ragon-admin web public disable` stops and removes it."
                )
            if self.switch.closed_marker.is_file():
                print("`/airgapped on` closed the public page.")
            print("The public page is off. `ragon-admin web public enable` turns it on.")
            return EXIT_OK
        name, staging = current
        report = self.certificate.report(name, staging=staging)
        lines = report.lines if report else [f"no certificate is kept for {name}"]
        print("\n".join(lines))
        print(f"public page: on, name {name}, authority {'staging' if staging else 'production'}")
        print(f"renewal timer: {self.timer.state()}")
        print(f"route tunnel: {self.switch.tunnel.state()}")
        if PublicWebLaunchd.here():
            print(f"note: {SLEEP_NOTE}")
        return EXIT_OK

    def deny(self, user: str, store: PublicWebStore | None = None) -> int:
        """`ragon-admin web public deny <user>`: bars the account from the internet (PW-6).

        The node's sign-in reads the list for every request, so the account's internet sessions
        end at their next request (PW-31); the account stays valid on the LAN.
        """
        return self._bar(user, True, store or PublicWebStore())

    def allow(self, user: str, store: PublicWebStore | None = None) -> int:
        """`ragon-admin web public allow <user>`: lifts the internet bar; ended sessions stay ended."""
        return self._bar(user, False, store or PublicWebStore())

    def unlock(self, user: str, store: PublicWebStore | None = None) -> int:
        """`ragon-admin web public unlock <user>`: lifts the sign-in lockout (PW-43, PW-53)."""
        try:
            key = (store or PublicWebStore()).request_unlock(user)
        except (OSError, PublicRouteError) as error:
            print(f"Not unlocked: {error}")
            return EXIT_FAILED
        print(f"{key} is unlocked at its next sign-in from the internet")
        return EXIT_OK

    def log(self, lines: int, folder: Path | None = None) -> int:
        """`ragon-admin web public log`: the newest lines of the node's access log (PW-47).

        What is past its days is removed first and never shown: the web server, which does the
        same on a timer, may not have run since.
        """
        kept = (folder or Path(ACCESS_LOG)).expanduser()
        today = datetime.now(UTC).date()
        oldest = (today - timedelta(days=ACCESS_LOG_DAYS - 1)).isoformat()
        code = EXIT_OK
        files: list[tuple[str, int, Path]] = []
        for path in kept.glob("access-*.log*"):
            named = ACCESS_LOG_FILE.fullmatch(path.name)
            if named is None:
                continue
            if named[1] >= oldest:
                # A day's newest lines are in `x.log`, its older ones in `x.log.1`, `.2`, ...
                files.append((named[1], -int(named[2] or 0), path))
                continue
            try:
                path.unlink(missing_ok=True)
            except OSError as error:
                print(
                    f"{path} is past its {ACCESS_LOG_DAYS} days and could not be removed: {error}"
                )
                code = EXIT_FAILED
        newest: list[str] = []
        for _, _, path in sorted(files, reverse=True):
            if len(newest) >= lines:
                break
            try:
                text = path.read_text(encoding="utf-8", errors="replace")
            except FileNotFoundError:
                continue
            except OSError as error:
                print(f"{path} could not be read: {error}")
                return EXIT_FAILED
            newest = text.splitlines()[-(lines - len(newest)) :] + newest
        print("\n".join(newest) if newest else "No request from the internet has been logged.")
        return code

    @staticmethod
    def _bar(user: str, barred: bool, store: PublicWebStore) -> int:
        try:
            changed = store.set_denied(user, barred)
        except PublicRouteError as error:
            print(f"Not changed: {error}")
            return EXIT_FAILED
        key = store.internet_key(user)
        if barred:
            print(f"{key} is barred from the internet" + ("" if changed else " already"))
        else:
            print(f"{key} may sign in from the internet" + ("" if changed else " already"))
        return EXIT_OK

    def schedule(self) -> int:
        """Arm scheduled renewal only while a public start is authorized."""
        if self.switch.close_if_airgapped() or self._current() is None:
            return EXIT_FAILED
        return EXIT_OK if self.timer.install() else EXIT_FAILED

    def renew(self) -> int:
        """The timer's run: close at `/airgapped on`, else renew when due and send a due notice."""
        if self.switch.close_if_airgapped():
            return EXIT_OK
        current = self._current()
        if current is None:
            return EXIT_OK
        name, staging = current
        outcome = self.certificate.renew_if_due(name, staging=staging)
        print(f"renewal for {name}: {outcome}")
        failed = outcome == OUTCOME_FAILED
        return EXIT_FAILED if self._send_notice(name, staging) is False or failed else EXIT_OK

    def _send_notice(self, name: str, staging: bool) -> bool:
        """True when no notice was due or it was stored and recorded; False when it could not be stored."""
        report = self.certificate.report(name, staging=staging)
        if report is None or report.notice is None:
            return True
        if not self.notice.send(report.notice):
            print(
                "The expiry notice could not be stored in the node monitor's outbox; retried next run."
            )
            return False
        try:
            self.certificate.notice_sent(name, staging=staging)
        except (PublicRouteError, OSError):
            print("The notice went out but could not be recorded; it may repeat on the next run.")
            return False
        return True
