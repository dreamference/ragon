"""`ragon-admin web public enable|status|renew` (PUBLIC_WEB PW-26, PW-24, PW-53; row PW3 wiring).

- `enable [--staging] --name N` gets the certificate first (from the staging service under `--staging`,
  PW-26), and only when that worked records the setting `ragon web serve` reads and installs the renewal
  timer: a failed or refused enable leaves the page off. It refuses at `/airgapped on` (PW-55) because
  the ACME exchange is refused there (PW-27).
- `status` prints the certificate lines, "expired" first (PW-24), then the setting and the timer.
- `renew` is what the timer runs: renews when due, and sends the notice once at expiry and once a day
  after until a valid certificate is in use. It exits 1 when a renewal fails (the alert unit then runs)
  or the notice could not be stored.

The name service, the box half (`setup`), the first-enable notice with its typed confirmation, `disable`
and the sign-in page are rows PW4, PW9 and PW6: until the last exists the listener answers 401 to every
path (`ragon-rs/web/src/public_wiring.rs`).
"""

from typing import Final

from dreamference.remote.remote_public_acme_error import AcmeError
from dreamference.remote.remote_public_route import NODE_HTTP_PORT
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_certificate import PublicWebCertificate
from dreamference.remote.remote_public_web_notice import PublicWebNotice
from dreamference.remote.remote_public_web_responder import ChallengeResponder
from dreamference.remote.remote_public_web_settings import PublicWebSettings
from dreamference.remote.remote_public_web_store import PublicWebStore, valid_name
from dreamference.remote.remote_public_web_timer import PublicWebTimer

EXIT_OK: Final[int] = 0
EXIT_FAILED: Final[int] = 1
EXIT_USAGE: Final[int] = 2
OUTCOME_FAILED: Final[str] = "failed"
PAGE_NOT_YET: Final[str] = (
    "The sign-in page is not served yet: until it is, the public address answers 401 to every request."
)


class PublicWebAdmin:
    """The three commands, on injected collaborators (the tests replace all of them)."""

    def __init__(
        self,
        certificate: PublicWebCertificate | None = None,
        settings: PublicWebSettings | None = None,
        notice: PublicWebNotice | None = None,
        timer: type[PublicWebTimer] = PublicWebTimer,
    ) -> None:
        """Takes the node's real folders and the real ACME transport when none are given."""
        self.certificate = certificate or PublicWebCertificate(PublicWebStore())
        self.settings = settings or PublicWebSettings()
        self.notice = notice or PublicWebNotice()
        self.timer = timer
        self.responder_port = NODE_HTTP_PORT

    def _current(self) -> tuple[str, bool] | None:
        """The recorded name and authority; None (and a sentence) when off or the file is unusable."""
        try:
            return self.settings.read()
        except PublicRouteError as error:
            print(f"The public page is off: {error}")
            return None

    def enable(self, name: str, *, staging: bool) -> int:
        """Gets the certificate, records the setting, installs the timer; 1 with the reason on failure."""
        if not valid_name(name):
            print(f"Not a usable public name: {name!r} (lowercase letters, digits, hyphens, dots).")
            return EXIT_USAGE
        try:
            # The air gap is checked before anything listens: on or unreadable never binds (PW-27, PW-55).
            self.certificate.refuse_when_airgapped()
            self.certificate.store.prepare(name, staging=staging)
            # No settings and no certificate yet, so `ragon web` has no port-80 responder: this one
            # answers the authority's HTTP-01 fetch and is closed whatever the outcome.
            with ChallengeResponder(
                self.certificate.store.challenge_folder(), self.responder_port
            ) as responder:
                self.certificate.obtain(name, staging=staging)
            self.certificate.refuse_when_airgapped()
            self.settings.write(name, staging=staging, live_responder=responder.reused)
        except (AcmeError, PublicRouteError, OSError, ValueError) as error:
            print(f"The public page is not enabled: {error}")
            return EXIT_FAILED
        installed = self.timer.install()
        timer = "installed" if installed else "NOT installed (systemctl --user failed)"
        kind = "a staging certificate (browsers do not trust it)" if staging else "a certificate"
        print(f"Obtained {kind} for {name}. Renewal timer: {timer}.")
        print("Restart the web server so it starts the listener: `ragon web start`.")
        print(PAGE_NOT_YET)
        return EXIT_OK if installed else EXIT_FAILED

    def status(self) -> int:
        """Prints the lines of the page's certificate, "expired" first, then the setting and the timer."""
        current = self._current()
        if current is None:
            print("The public page is off. `ragon-admin web public enable --name N` turns it on.")
            return EXIT_OK
        name, staging = current
        report = self.certificate.report(name, staging=staging)
        lines = report.lines if report else [f"no certificate is kept for {name}"]
        print("\n".join(lines))
        print(f"public page: on, name {name}, authority {'staging' if staging else 'production'}")
        print(f"renewal timer: {self.timer.state()}")
        return EXIT_OK

    def renew(self) -> int:
        """The timer's run: renew when due, then the notice when one is due."""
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
