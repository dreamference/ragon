"""Getting, renewing and reporting the certificate of the public page (PUBLIC_WEB row PW3).

Ties the ACME client (`remote_public_acme`), the folders (`remote_public_web_store`) and the rules
(`remote_public_web_rules`):

- `obtain` asks the authority for a certificate now (`web public enable`, `--staging` for the staging
  service) and installs it; `renew_if_due` is what a timer calls: it renews at one third of the
  lifetime remaining, keeps the working certificate when a renewal fails and records the failure.
- An expired certificate is never removed: `ragon web` keeps serving it (owner answer Q110), the
  record says `expired`, and `notice` returns the text for the node's notice channel once at
  expiry and once a day after, until a valid certificate is in use.
- Both ask the name servers first and refuse while the name lacks the two CAA records that let only
  this node's ACME account have a certificate (`remote_public_web_caa`). Every timer run asks, also
  when no renewal is due; a page that is on stays on, and `report` says what is missing.
- Both refuse to reach the authority at `/airgapped on`, and when the level cannot be read (PW-27).

The admin command, the banner and the notice channel are later rows (PW9, PW6); this module gives
them `report`, whose lines, banner text and notice are tested here.
"""

import contextlib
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
from dreamference.remote.remote_public_web_caa import CaaRecord, require
from dreamference.remote.remote_public_web_caa_error import PublicWebCaaError
from dreamference.remote.remote_public_web_dns import PublicWebDns
from dreamference.remote.remote_public_web_report import CertificateReport
from dreamference.remote.remote_public_web_rules import (
    DAY_S,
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
CAA_FIELDS: Final[tuple[str, ...]] = ("caa_ok", "caa_fault", "caa_unread", "caa_notice")
RENEW_COMMAND: Final[str] = "ragon-admin web public renew"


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
        self.read_caa: Callable[[str], list[list[CaaRecord]]] = PublicWebDns().caa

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

    def _permitted_client(self, name: str, *, staging: bool) -> AcmeClient:
        """A client whose account the name's CAA records let in; raises when they do not."""
        self._refuse_when_airgapped()
        self.store.prepare(name, staging=staging)
        client = AcmeClient(
            self.directory or directory_url(staging=staging),
            self.transport,
            load_account_key(self.store, staging=staging),
            self.sleep,
            self.clock,
        )
        require(name, client.register(), self.read_caa(name))
        client.caa_ok = int(self.clock())
        return client

    def check_caa(self, name: str, *, staging: bool = False) -> AcmeClient:
        """Raises unless every name server holds exactly the two CAA records; the result is kept.

        Returns:
            AcmeClient: The client whose account they let in, for the `obtain` that follows.
        """
        try:
            client = self._permitted_client(name, staging=staging)
        except PublicWebCaaError as error:
            self._record_caa(name, [error.fault, *error.records], None, staging=staging)
            raise
        except (AcmeError, PublicRouteError, OSError, ValueError) as error:
            self._record_caa(name, None, str(error)[:ERROR_LIMIT], staging=staging)
            raise
        self._record_caa(name, None, None, staging=staging)
        return client

    def look_at_caa(self, name: str, *, staging: bool = False) -> None:
        """`check_caa` for `status`: what it finds is in the record, so nothing is raised."""
        if self._window(name, staging=staging) is None:
            return
        with contextlib.suppress(AcmeError, PublicRouteError, OSError, ValueError):
            self.check_caa(name, staging=staging)

    def _record_caa(
        self, name: str, fault: list[str] | None, unread: str | None, *, staging: bool
    ) -> None:
        """Keeps what the last look found; records that cannot be read leave an earlier fault.

        `caa_ok` is the time of the last good look: a wrong or an unanswered one does not move it.
        """
        try:
            if self.store.serving(name, staging=staging) is None:
                return
            with self.store.state_lock():
                record: dict[str, Any] = dict(self.store.state(name, staging=staging) or {})
                record["caa_unread"] = unread
                if unread is None:
                    known = fault is not None and self._caa_fault(record) is not None
                    record["caa_fault"] = fault
                    record["caa_notice"] = record.get("caa_notice") if known else None
                if unread is None and fault is None:
                    record["caa_ok"] = int(self.clock())
                self.store.save_state(name, record, staging=staging)
        except (PublicRouteError, OSError):
            return  # as in `_record_failure`: the caller still says what it found

    def obtain(
        self, name: str, *, staging: bool = False, client: AcmeClient | None = None
    ) -> IssuedCertificate:
        """Gets a certificate for `name` and installs it, replacing the kept one only on success.

        `client` is what `check_caa` returned just before; without one the CAA records are looked at.
        """
        self._refuse_when_airgapped()
        client = client or self.check_caa(name, staging=staging)
        issued = client.obtain(name, self.store)
        now = int(self.clock())
        # Held from before the certificate is there: a status that sees it writes after this state.
        with self.store.state_lock():
            # A look at the CAA records while the authority worked may have found them wrong.
            record: dict[str, Any] = {"caa_ok": client.caa_ok}
            if self.store.serving(name, staging=staging) is not None:
                record = self.store.state(name, staging=staging) or {}
            self.store.install(name, issued.key_pem, issued.chain_pem, staging=staging)
            self.store.save_state(
                name,
                {
                    **{field: record.get(field) for field in CAA_FIELDS},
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
        """`kept`, `renewed`, `refused` (air-gapped) or `failed`; a failure keeps the old certificate.

        The CAA records are looked at on every run, also when the certificate is kept.
        """
        now = int(self.clock())
        window = self._window(name, staging=staging)
        kept = window is not None and not renew_due(window, now)
        try:
            self._refuse_when_airgapped()
        except PublicRouteError:
            return "kept" if kept else "refused"
        try:
            client = self.check_caa(name, staging=staging)
            if kept:
                return "kept"
            self.obtain(name, staging=staging, client=client)
        except (AcmeError, PublicRouteError, OSError, ValueError) as error:
            if kept:
                return "kept"
            self._record_failure(name, window, now, str(error), staging=staging)
            return "failed"
        return "renewed"

    def _record_failure(
        self, name: str, window: CertificateWindow | None, now: int, error: str, *, staging: bool
    ) -> None:
        try:
            with self.store.state_lock():
                record: dict[str, Any] = dict(self.store.state(name, staging=staging) or {})
                record["renewal_failed"] = True
                record["last_error"] = error[:ERROR_LIMIT]
                if window is not None:
                    record["not_before"] = window.not_before
                    record["not_after"] = window.not_after
                record.setdefault("issued_at", now)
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
            [
                *status_lines(window, now, name, renewal_failed=failed),
                *self._caa_lines(name, record),
            ],
            banner_text(state, name),
            notice,
            self._caa_notice(name, record, now),
        )

    @staticmethod
    def _caa_fault(record: dict[str, Any]) -> list[str] | None:
        """The sentence and the two records of the last look; None when nothing was wrong."""
        fault = record.get("caa_fault")
        usable = isinstance(fault, list) and fault and all(isinstance(line, str) for line in fault)
        return fault if usable else None

    @classmethod
    def _caa_lines(cls, name: str, record: dict[str, Any]) -> list[str]:
        """What `status` says about the CAA records; nothing while they are right."""
        lines = []
        if fault := cls._caa_fault(record):
            lines = [
                f"WARNING: {fault[0]} The page stays on, but its certificate is not renewed. "
                f"Add these, then run `{RENEW_COMMAND}`:",
                *(f"  {line}" for line in fault[1:]),
            ]
        if isinstance(unread := record.get("caa_unread"), str):
            lines.append(
                f"WARNING: the CAA records of {name} could not be checked ({unread}). "
                "The certificate is not renewed until they can be."
            )
        return lines

    @classmethod
    def _caa_notice(cls, name: str, record: dict[str, Any], now: int) -> str | None:
        """The notice about the CAA records: at once, then daily while wrong or not checked."""
        last = record.get("caa_notice")
        sent = isinstance(last, int) and not isinstance(last, bool) and 0 <= now - last < DAY_S
        if sent:
            return None
        if cls._caa_fault(record) is None:
            if not isinstance(record.get("caa_unread"), str):
                return None
            return (
                f"The CAA records of {name} could not be checked. The public page stays on, but its "
                "certificate is not renewed until they can be. `ragon-admin web public status` "
                "shows why."
            )
        return (
            f"The CAA records of {name} are missing or different. The public page stays on, but its "
            "certificate is not renewed. `ragon-admin web public status` shows the two records to add."
        )

    def notice_sent(self, name: str, *, staging: bool = False, caa: bool = False) -> None:
        """Records that today's notice went out (so the next is a day later)."""
        with self.store.state_lock():
            record: dict[str, Any] = dict(self.store.state(name, staging=staging) or {})
            record["caa_notice" if caa else "last_notice"] = int(self.clock())
            self.store.save_state(name, record, staging=staging)
