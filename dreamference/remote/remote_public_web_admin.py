"""`ragon-admin web public enable|status|renew` (PUBLIC_WEB PW-26, PW-24, PW-53; row PW3 wiring).

- `enable [--staging] --name N` gets the certificate first (from the staging service under `--staging`,
  PW-26), and only when that worked records the setting `ragon web serve` reads and installs the renewal
  timer: a failed or refused enable leaves the page off. It refuses at `/airgapped on` (PW-55) because
  the ACME exchange is refused there (PW-27).
- `status` prints the certificate lines, "expired" first (PW-24), then the setting and the timer.
- `renew` is what the timer runs: renews when due, and sends the notice once at expiry and once a day
  after until a valid certificate is in use. It exits 1 when a renewal fails (the alert unit then runs)
  or the notice could not be stored.

Row PW9 adds the switch around them: `enable` first refuses at `/airgapped on`, without the box half
(`setup`, PW-11) and with no account that can sign in (PW-53), then shows the first-enable notice and
needs its typed confirmation (PW-54), and only then asks the authority for a certificate, records the
setting and starts the route's tunnel unit. `disable [--forget]` records the page as off first, stops
and removes the tunnel unit, asks the node to end every internet session and, with `--forget`, deletes
the certificate and key. `close_if_airgapped` is what `/airgapped on` means for the page (PW-55):
it is run by every command here and by the renewal timer, and the node's web server does the same
within seconds on its own side. The name service and the sign-in page are rows PW4 and PW6: until the
last is wired the listener answers 401 to every path (`ragon-rs/web/src/public_wiring.rs`).
"""

import os
from pathlib import Path
from typing import Final

from dreamference.remote.remote_public_acme_error import AcmeError
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_certificate import PublicWebCertificate
from dreamference.remote.remote_public_web_gates import PublicWebGates
from dreamference.remote.remote_public_web_notice import PublicWebNotice
from dreamference.remote.remote_public_web_settings import PublicWebSettings
from dreamference.remote.remote_public_web_store import PublicWebStore, valid_name
from dreamference.remote.remote_public_web_timer import PublicWebTimer
from dreamference.remote.remote_public_web_tunnel import PublicWebTunnel

EXIT_OK: Final[int] = 0
EXIT_FAILED: Final[int] = 1
EXIT_USAGE: Final[int] = 2
OUTCOME_FAILED: Final[str] = "failed"
AIRGAP_OFF: Final[str] = "off"
AIRGAP_SENTENCE: Final[str] = (
    "/airgapped is on: the public page is a network entrance and stays closed. "
    "Turn it off with /airgapped off, then run `ragon-admin web public enable` again."
)
PAGE_NOT_YET: Final[str] = (
    "The sign-in page is not served yet: until it is, the public address answers 401 to every request."
)


class PublicWebAdmin:
    """The commands, on injected collaborators (the tests replace all of them)."""

    def __init__(
        self,
        certificate: PublicWebCertificate | None = None,
        settings: PublicWebSettings | None = None,
        notice: PublicWebNotice | None = None,
        timer: type[PublicWebTimer] = PublicWebTimer,
        tunnel: type[PublicWebTunnel] = PublicWebTunnel,
        gates: PublicWebGates | None = None,
    ) -> None:
        """Takes the node's real folders and the real ACME transport when none are given."""
        self.certificate = certificate or PublicWebCertificate(PublicWebStore())
        self.settings = settings or PublicWebSettings()
        self.notice = notice or PublicWebNotice()
        self.timer = timer
        self.tunnel = tunnel
        gates = gates or PublicWebGates()
        self.first_notice = gates.first_notice
        self.accounts = gates.accounts
        self.setup = gates.setup
        self.airgapped = gates.airgapped
        self.dns_name = gates.dns_name
        self.closed_marker: Path = gates.closed_marker
        self.end_request: Path = gates.end_request

    def _current(self) -> tuple[str, bool] | None:
        """The recorded name and authority; None (and a sentence) when off or the file is unusable."""
        try:
            return self.settings.read()
        except PublicRouteError as error:
            print(f"The public page is off: {error}")
            return None

    def _level_is_off(self) -> bool:
        """True only when the level was read and is `off`; an unreadable level counts as on."""
        try:
            return self.airgapped() == AIRGAP_OFF
        except (OSError, ValueError, RuntimeError):
            return False

    def _refusal(self) -> str | None:
        """Why `enable` may not go on: the air-gap level, the box half, no account that can sign in."""
        if not self._level_is_off():
            return AIRGAP_SENTENCE
        if not self.setup():
            return (
                "The relay box's half is not set up: run `ragon-admin web public setup` first "
                "(the page needs its route on the box)."
            )
        try:
            eligible = self.accounts()
        except (OSError, ValueError, RuntimeError):
            eligible = None
        if eligible is None:
            return (
                "Cannot check that an account can sign in from the internet, so the page is not "
                "opened: a page nobody can sign in to is a configuration error."
            )
        if eligible < 1:
            return (
                "No account has a password that passes the internet sign-in rule (at least 12 "
                "characters, not a common one): set one, because a page nobody can sign in to is a "
                "configuration error."
            )
        if not self.dns_name():
            return "remote access to the relay box is not set up."
        return None

    def enable(self, name: str, *, staging: bool) -> int:
        """Checks the gates, shows the notice, then gets the certificate, records the setting, starts the route.

        Nothing is written and nothing leaves the machine before every gate has passed; a failure after
        the setting was recorded turns the page off again.
        """
        if not valid_name(name):
            print(f"Not a usable public name: {name!r} (lowercase letters, digits, hyphens, dots).")
            return EXIT_USAGE
        reason = self._refusal()
        if reason is not None:
            print(f"The public page is not enabled: {reason}")
            return EXIT_FAILED
        dns_name = self.dns_name() or ""
        if not self.first_notice.confirm(name, staging=staging):
            print("The public page is not enabled: the notice was not confirmed.")
            return EXIT_FAILED
        try:
            self.certificate.obtain(name, staging=staging)
            self.settings.write(name, staging=staging)
        except (AcmeError, PublicRouteError, OSError, ValueError) as error:
            print(f"The public page is not enabled: {error}")
            return EXIT_FAILED
        self.closed_marker.unlink(missing_ok=True)
        if not self.tunnel.install(dns_name):
            self._close()
            print("The public page is not enabled: the route's tunnel could not be started.")
            return EXIT_FAILED
        installed = self.timer.install()
        timer = "installed" if installed else "NOT installed (systemctl --user failed)"
        kind = "a staging certificate (browsers do not trust it)" if staging else "a certificate"
        print(f"Obtained {kind} for {name}. Renewal timer: {timer}.")
        print("Restart the web server so it starts the listener: `ragon web start`.")
        print(PAGE_NOT_YET)
        return EXIT_OK if installed else EXIT_FAILED

    def _close(self) -> bool:
        """Records the page as off, closes the route, asks for every session to end; False on a doubt.

        The setting goes first: whatever fails after it, a restart finds the page off.
        """
        closed = True
        try:
            self.settings.turn_off()
        except OSError as error:
            print(f"The setting could not be turned off: {error}")
            closed = False
        if not self.tunnel.remove():
            print(
                "The route's tunnel could not be stopped; stop ragon-public-tunnel.service by hand."
            )
            closed = False
        if not self._end_sessions():
            print("The node could not be asked to end the internet sessions; restart `ragon web`.")
            closed = False
        return closed

    def _end_sessions(self) -> bool:
        """Leaves the request the node's web server reads to end every internet session (PW-55)."""
        try:
            self.end_request.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
            handle = os.open(self.end_request, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            with os.fdopen(handle, "w", encoding="utf-8") as stream:
                stream.write("end-all\n")
        except OSError:
            return False
        return True

    def disable(self, *, forget: bool = False) -> int:
        """Closes the page; keeps the certificate and key unless `forget`."""
        name = None
        try:
            current = self.settings.read()
            name = current[0] if current else None
        except PublicRouteError:
            name = None
        closed = self._close()
        if forget:
            name = name or self._remembered_name()
            if name is None:
                print("No name is recorded, so there is no certificate to forget.")
            else:
                try:
                    self.certificate.store.forget(name)
                except (PublicRouteError, OSError) as error:
                    print(f"The certificate and key could not be deleted: {error}")
                    closed = False
        print(
            "The public page is off: the listener closes, the route is stopped, every session ends."
        )
        return EXIT_OK if closed else EXIT_FAILED

    def _remembered_name(self) -> str | None:
        """The name of a page that is off (the setting keeps it), for `--forget`."""
        try:
            import tomllib

            data = tomllib.loads(self.settings.path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return None
        name = data.get("name")
        return name if isinstance(name, str) and valid_name(name) else None

    def close_if_airgapped(self) -> bool:
        """`/airgapped on` for the page (PW-55): off, route stopped, sessions ended, and it stays off.

        Returns:
            bool: True when the page had to be closed. Nothing is done at `off` or when the page is
            already off and has no tunnel unit. The marker makes the next `web public` command say
            why the page is off; `enable` clears it.
        """
        if self._level_is_off():
            return False
        try:
            on = self.settings.read() is not None
        except PublicRouteError:
            on = True
        if not on and not self.tunnel.enabled():
            return False
        self._close()
        try:
            self.closed_marker.parent.mkdir(parents=True, exist_ok=True)
            self.closed_marker.write_text("closed by /airgapped on\n", encoding="utf-8")
        except OSError:
            pass
        print(
            "/airgapped is on: the public page was closed and stays off until you enable it again."
        )
        return True

    def status(self) -> int:
        """Prints the lines of the page's certificate, "expired" first, then the setting and the timer."""
        if self.close_if_airgapped():
            return EXIT_OK
        current = self._current()
        if current is None:
            if self.closed_marker.is_file():
                print(
                    "The public page was closed by /airgapped on and is off: run "
                    "`ragon-admin web public enable --name N` to turn it on again."
                )
            else:
                print(
                    "The public page is off. `ragon-admin web public enable --name N` turns it on."
                )
            return EXIT_OK
        name, staging = current
        report = self.certificate.report(name, staging=staging)
        lines = report.lines if report else [f"no certificate is kept for {name}"]
        print("\n".join(lines))
        print(f"public page: on, name {name}, authority {'staging' if staging else 'production'}")
        print(f"renewal timer: {self.timer.state()}")
        print(f"route tunnel: {self.tunnel.state()}")
        return EXIT_OK

    def renew(self) -> int:
        """The timer's run: close the page at `/airgapped on`, else renew when due and send the notice."""
        if self.close_if_airgapped():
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
