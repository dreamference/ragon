"""Getting, renewing and reporting the certificate of the public page (PUBLIC_WEB row PW3).

Ties the ACME client (`remote_public_acme`), the folders (`remote_public_web_store`) and the rules
(`remote_public_web_rules`):

- `obtain` asks the authority for a certificate now (`web public enable`, `--staging` for the staging
  service) and installs it; `renew_if_due` is what a timer calls: it renews at one third of the
  lifetime remaining, keeps the working certificate when a renewal fails and records the failure.
- An expired certificate is never removed: `ragon web` keeps serving it (owner answer Q110), the
  record says `expired`, and `notice` returns the text for the node's notice channel once at
  expiry and once a day after, until a valid certificate is in use.
- Both refuse to reach the authority at `/airgapped on`, and when the level cannot be read (PW-27).

The admin command, the banner and the notice channel are later rows (PW9, PW6); this module gives
them `report`, whose lines, banner text and notice are tested here.
"""

import time
from collections.abc import Callable
from typing import Any, Final

from cryptography import x509

from dreamference.config.airgapped_resolver import AirgappedResolver
from dreamference.remote.remote_public_acme import (
    AcmeClient,
    directory_url,
    load_account_key,
)
from dreamference.remote.remote_public_acme_error import AcmeError
from dreamference.remote.remote_public_acme_http import UrllibTransport
from dreamference.remote.remote_public_acme_issued import IssuedCertificate
from dreamference.remote.remote_public_acme_transport import AcmeTransport
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_report import CertificateReport
from dreamference.remote.remote_public_web_rules import (
    LEVEL_EXPIRED,
    CertificateWindow,
    banner_text,
    level,
    notice_due,
    renew_due,
    status_lines,
)
from dreamference.remote.remote_public_web_store import PublicWebStore

AIRGAPPED_OFF: Final[str] = "off"
ERROR_LIMIT: Final[int] = 200


class PublicWebCertificate:
    """The certificate of one public name on one authority."""

    def __init__(
        self,
        store: PublicWebStore,
        transport: AcmeTransport | None = None,
        airgapped: Callable[[], str] = AirgappedResolver.level,
        clock: Callable[[], float] = time.time,
        sleep: Callable[[float], None] = time.sleep,
        directory: str | None = None,
    ) -> None:
        """`airgapped` returns the level in force (`on` when it cannot be read)."""
        self.store = store
        self.transport = transport or UrllibTransport()
        self.airgapped = airgapped
        self.clock = clock
        self.sleep = sleep
        self.directory = directory

    # -- reading the kept certificate -------------------------------------------------------------

    def _window(self, name: str, *, staging: bool) -> CertificateWindow | None:
        """The dates of the kept certificate, read from the certificate itself (not from the record)."""
        pem = self.store.serving(name, staging=staging)
        if pem is None:
            return None
        try:
            leaf = x509.load_pem_x509_certificates(pem)[0]
        except (ValueError, IndexError):
            return None
        return CertificateWindow(
            int(leaf.not_valid_before_utc.timestamp()), int(leaf.not_valid_after_utc.timestamp())
        )

    # -- getting a certificate --------------------------------------------------------------------

    def _refuse_when_airgapped(self) -> None:
        try:
            current = self.airgapped()
        except (OSError, ValueError, RuntimeError) as error:
            raise PublicRouteError(
                "the air-gap level cannot be read; the authority is not asked"
            ) from error
        if current != AIRGAPPED_OFF:
            raise PublicRouteError("/airgapped is on: the authority is not asked")

    def obtain(self, name: str, *, staging: bool = False) -> IssuedCertificate:
        """Gets a certificate for `name` and installs it, replacing the kept one only on success."""
        self._refuse_when_airgapped()
        self.store.prepare(name, staging=staging)
        client = AcmeClient(
            self.directory or directory_url(staging=staging),
            self.transport,
            load_account_key(self.store, staging=staging),
            self.sleep,
            self.clock,
        )
        issued = client.obtain(name, self.store)
        self.store.install(name, issued.key_pem, issued.chain_pem, staging=staging)
        now = int(self.clock())
        self.store.save_state(
            name,
            {
                "not_before": issued.not_before,
                "not_after": issued.not_after,
                "issued_at": now,
                "renewal_failed": False,
                "last_error": None,
                "last_notice": None,
            },
            staging=staging,
        )
        return issued

    def due(self, name: str, *, staging: bool = False) -> bool:
        """Whether a certificate has to be asked for: none is kept, or its renewal is due.

        Turning the page off and on again keeps the certificate: the authority issues only a few a
        week for one name.
        """
        window = self._window(name, staging=staging)
        return window is None or renew_due(window, int(self.clock()))

    def renew_if_due(self, name: str, *, staging: bool = False) -> str:
        """`kept`, `renewed`, `refused` (air-gapped) or `failed`; a failure keeps the old certificate."""
        now = int(self.clock())
        window = self._window(name, staging=staging)
        if window is not None and not renew_due(window, now):
            return "kept"
        try:
            self._refuse_when_airgapped()
        except PublicRouteError:
            return "refused"
        try:
            self.obtain(name, staging=staging)
        except (AcmeError, PublicRouteError, OSError, ValueError) as error:
            self._record_failure(name, window, now, str(error), staging=staging)
            return "failed"
        return "renewed"

    def _record_failure(
        self, name: str, window: CertificateWindow | None, now: int, error: str, *, staging: bool
    ) -> None:
        try:
            record: dict[str, Any] = dict(self.store.state(name, staging=staging) or {})
        except (PublicRouteError, OSError):
            return
        record["renewal_failed"] = True
        record["last_error"] = error[:ERROR_LIMIT]
        if window is not None:
            record["not_before"], record["not_after"] = window.not_before, window.not_after
        record.setdefault("issued_at", now)
        try:
            self.store.save_state(name, record, staging=staging)
        except (PublicRouteError, OSError):
            return  # a store that refuses writes cannot keep the record; the caller still says "failed"

    # -- saying what is wrong ---------------------------------------------------------------------

    def report(self, name: str, *, staging: bool = False) -> CertificateReport | None:
        """The status lines, banner and notice text; None when no certificate is kept yet."""
        window = self._window(name, staging=staging)
        if window is None:
            return None
        now = int(self.clock())
        record = self.store.state(name, staging=staging) or {}
        failed = bool(record.get("renewal_failed"))
        state = level(window, now, renewal_failed=failed)
        last = record.get("last_notice")
        last_notice = last if isinstance(last, int) and not isinstance(last, bool) else None
        notice = None
        if state == LEVEL_EXPIRED and notice_due(window, now, last_notice):
            notice = banner_text(state, name)
        return CertificateReport(
            state,
            status_lines(window, now, name, renewal_failed=failed),
            banner_text(state, name),
            notice,
        )

    def notice_sent(self, name: str, *, staging: bool = False) -> None:
        """Records that today's notice went out (so the next is a day later)."""
        record: dict[str, Any] = dict(self.store.state(name, staging=staging) or {})
        record["last_notice"] = int(self.clock())
        self.store.save_state(name, record, staging=staging)
