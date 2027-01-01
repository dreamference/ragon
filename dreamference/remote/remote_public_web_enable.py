"""`ragon-admin web public enable`: every gate first, then the page, step by step (PW-53, PW-54).

Nothing is written and nothing leaves the node before the gates have passed. The certificate
authority's check arrives through the route and is answered by the web server, so the setting, the
route and the web server come before the certificate. Any failure after the first write closes the page
again (`PublicWebSwitch.close`).
"""

import contextlib
import sqlite3
import sys
from typing import Final

from dreamference.node.node_settings import ROLE_SECONDARY, NodeSettings
from dreamference.remote.remote_public_acme import AcmeClient
from dreamference.remote.remote_public_acme_error import AcmeError
from dreamference.remote.remote_public_record import RemotePublicRecord
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_setup import SWITCH_OFF
from dreamference.remote.remote_public_web_accounts import PublicWebAccounts
from dreamference.remote.remote_public_web_certificate import PublicWebCertificate
from dreamference.remote.remote_public_web_first_notice import PublicWebFirstNotice
from dreamference.remote.remote_public_web_launchd import SLEEP_NOTE, PublicWebLaunchd
from dreamference.remote.remote_public_web_notice import PublicWebNotice, deliver
from dreamference.remote.remote_public_web_switch import PublicWebSwitch
from dreamference.remote.remote_public_web_timer import PublicWebTimer
from dreamference.remote.remote_record_error import RemoteRecordError

EXIT_OK: Final[int] = 0
EXIT_FAILED: Final[int] = 1
AIRGAP_SENTENCE: Final[str] = (
    "/airgapped is on, and the public page is an entrance from the network. Turn it off with "
    "/airgapped off, then run `ragon-admin web public enable` again."
)
FAILURES: Final = (AcmeError, PublicRouteError, OSError, ValueError, RuntimeError, sqlite3.Error)


class PublicWebEnable:
    """The on side of the switch, on collaborators the tests replace."""

    def __init__(
        self,
        switch: PublicWebSwitch | None = None,
        certificate: PublicWebCertificate | None = None,
        accounts: PublicWebAccounts | None = None,
        first_notice: PublicWebFirstNotice | None = None,
        timer: type[PublicWebTimer] = PublicWebTimer,
        notice: PublicWebNotice | None = None,
    ) -> None:
        """Takes the node's real files, units and the real authority when none are given."""
        self.switch = switch or PublicWebSwitch()
        self.store = self.switch.store
        self.certificate = certificate or PublicWebCertificate(self.store)
        self.accounts = accounts or PublicWebAccounts(self.store)
        self.first_notice = first_notice or PublicWebFirstNotice()
        self.timer = timer
        self.notice = notice or PublicWebNotice()

    def _refusal(self, name: str | None) -> str | None:
        """Why this node may not open the page; None when it may."""
        if not NodeSettings.public_web():
            return SWITCH_OFF
        if not (sys.platform.startswith("linux") or PublicWebLaunchd.here()):
            return "in this release only a node that runs Linux or macOS can open it."
        if NodeSettings.role() == ROLE_SECONDARY:
            return "only the primary node serves it."
        return self._route_refusal(name) if self.switch.airgap_is_off() else AIRGAP_SENTENCE

    @staticmethod
    def _route_refusal(name: str | None) -> str | None:
        """Why the relay box's half does not carry the page; None when it does."""
        route = RemotePublicRecord.read()
        if route is None:
            return "the relay box has no route for it: run `ragon-admin web public setup` first."
        if name not in (None, route.public_name):
            return f"the route on {route.box} is for {route.public_name}, not {name}."
        return None

    @RemoteRecordError.said
    def enable(self, name: str | None = None, *, staging: bool = False) -> int:
        """`ragon-admin web public enable [--name N] [--staging]`.

        Args:
            name: The public name; the one of the route when None.
            staging: Use the authority's staging service, whose certificates no browser trusts.

        Returns:
            int: 0 when the page serves its certificate through the route.
        """
        reason = self._refusal(name) or self.accounts.problem()
        route = RemotePublicRecord.read()
        if reason is None and route is not None:
            confirmed = self.first_notice.confirm(route.public_name, staging=staging)
            reason = None if confirmed else "the notice was not confirmed."
        if reason is not None or route is None:
            print(f"The public page is not enabled: {reason}")
            return EXIT_FAILED
        try:
            client = self.certificate.check_caa(route.public_name, staging=staging)
        except FAILURES as error:
            return self._refused_by_caa(error)
        if self.switch.settings.recorded_on() and not self.switch.close():
            print("The public page is not enabled: the page that was on could not be closed first.")
            return EXIT_FAILED
        try:
            failure = self._open(route.public_name, route.box, client, staging=staging)
        except BaseException:  # also an interrupted wait: never leave the page half open
            self.switch.close()
            raise
        if failure is not None:
            self.switch.close()
            print(f"The public page is not enabled: {failure}")
            return EXIT_FAILED
        print(f"The public page is on: https://{route.public_name}")
        if PublicWebLaunchd.here():
            print(f"Note: {SLEEP_NOTE}.")
        if staging:
            print("Its certificate is from the staging service: every browser warns about it.")
        return EXIT_OK

    def _refused_by_caa(self, error: Exception) -> int:
        """Says why the name's CAA records stop `enable`, and sends the notice of a page that is on."""
        print(f"The public page is not enabled: {str(error) or type(error).__name__}")
        if self.switch.settings.recorded_on():
            print("The page that is on stays on.")
            with contextlib.suppress(PublicRouteError, OSError):  # the timer's run sends it then
                self._send_caa_notice()
        return EXIT_FAILED

    def _send_caa_notice(self) -> None:
        current = self.switch.settings.read()
        if current is None:
            return
        report = self.certificate.report(current[0], staging=current[1])
        if report is None or not report.caa_notice:
            return
        failure = deliver(self.notice, self.certificate, current, report.caa_notice, caa=True)
        if failure is not None:
            print(failure)

    def _open(self, name: str, box: str, client: AcmeClient, *, staging: bool) -> str | None:
        """Every step; the sentence of the first failure, or None."""
        try:
            with self.store.issuing(name):
                return self._start(name, box, staging=staging) or self._certify(
                    name, client, staging=staging
                )
        except FAILURES as error:
            return str(error) or type(error).__name__

    def _start(self, name: str, box: str, *, staging: bool) -> str | None:
        """The setting, the route's tunnel and a web server that answers the authority's check."""
        self.switch.settings.write(name, staging=staging)
        self.switch.closed_marker.unlink(missing_ok=True)
        if not self.switch.tunnel.install(box):
            return "the route's tunnel could not be started."
        if not self.switch.service.restart():
            return "the web server could not be restarted."
        if not self.switch.service.answers_challenge(name, self.store):
            return "the web server does not answer on the page's port 80 (see its log)."
        return None

    def _certify(self, name: str, client: AcmeClient, *, staging: bool) -> str | None:
        """The certificate, the web server that presents it, and its renewal."""
        if self.certificate.due(name, staging=staging):
            self.certificate.obtain(name, staging=staging, client=client)
        pem = self.store.serving(name, staging=staging)
        with self.store.names_lock():
            names = self.store.names()
            if name not in names.values():
                self.store.save_names(name, names["own"])
        if not self.switch.service.restart():
            return "the web server could not be restarted with the certificate."
        if pem is None or not self.switch.service.presents(name, pem):
            return "the web server does not present the page's certificate (see its log)."
        if not self.timer.install():
            return "the certificate's renewal timer could not be installed."
        return None


__all__ = ["PublicWebEnable"]
