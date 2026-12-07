"""When the public page's certificate is renewed, warned about and reported expired (PW-23, PW-24).

Pure functions of the certificate's dates and the clock; nothing here reads a file or a socket. The
Rust side (`ragon-rs/web/src/public_cert.rs`) applies the same rules to the same table
(`ragon-rs/web/vectors/public-web-cert/rules.json`), so the status line, the page's banner and the notice
cannot disagree.

An expired certificate keeps serving (owner answer Q110): the level `expired` raises notices, it
never stops the listener.
"""

import dataclasses
from typing import Final

DAY_S: Final[int] = 86400
# A renewal that has failed raises a warning when this many days (or fewer) remain.
WARN_DAYS: Final[int] = 14
# Renewed at one third of the certificate's own lifetime remaining.
RENEW_FRACTION: Final[int] = 3
LEVEL_OK: Final[str] = "ok"
LEVEL_WARNING: Final[str] = "warning"
LEVEL_EXPIRED: Final[str] = "expired"
LEVELS: Final[tuple[str, ...]] = (LEVEL_OK, LEVEL_WARNING, LEVEL_EXPIRED)


@dataclasses.dataclass(frozen=True)
class CertificateWindow:
    """A certificate's validity in seconds since the epoch."""

    not_before: int
    not_after: int

    def remaining(self, now: int) -> int:
        """Seconds until expiry (negative once expired)."""
        return self.not_after - now

    def lifetime(self) -> int:
        """The certificate's own lifetime in seconds."""
        return self.not_after - self.not_before


def renew_due(window: CertificateWindow, now: int) -> bool:
    """Whether a renewal should be attempted: a third of the lifetime or less remains.

    A window that makes no sense (not after not before) is always due: fail towards renewing.
    """
    lifetime = window.lifetime()
    if lifetime <= 0:
        return True
    return window.remaining(now) * RENEW_FRACTION <= lifetime


def level(window: CertificateWindow, now: int, *, renewal_failed: bool) -> str:
    """`expired` once the date has passed; `warning` when a renewal failed and 14 days or fewer remain."""
    remaining = window.remaining(now)
    if remaining <= 0:
        return LEVEL_EXPIRED
    if renewal_failed and remaining <= WARN_DAYS * DAY_S:
        return LEVEL_WARNING
    return LEVEL_OK


def notice_due(window: CertificateWindow, now: int, last_notice: int | None) -> bool:
    """Whether the node's notice channel gets a notice now: once at expiry, then once a day.

    The notice repeats until a valid certificate is in use, which is when `level` stops saying
    `expired`; the caller clears `last_notice` then.
    """
    if level(window, now, renewal_failed=False) != LEVEL_EXPIRED:
        return False
    if last_notice is None or last_notice < window.not_after:
        return True
    return now - last_notice >= DAY_S


def status_lines(
    window: CertificateWindow, now: int, name: str, *, renewal_failed: bool
) -> list[str]:
    """The lines of `ragon-admin web public status` for the certificate; "expired" is the first."""
    state = level(window, now, renewal_failed=renewal_failed)
    remaining = window.remaining(now)
    if state == LEVEL_EXPIRED:
        days = (-remaining) // DAY_S
        return [
            f"EXPIRED: the certificate for {name} expired {days} days ago; the page keeps serving it "
            "and browsers warn every visitor. Renewal is retried.",
        ]
    days = remaining // DAY_S
    if state == LEVEL_WARNING:
        return [
            f"WARNING: renewing the certificate for {name} has failed; it expires in {days} days."
        ]
    return [f"certificate for {name}: valid, {days} days left"]


def banner_text(state: str, name: str) -> str | None:
    """The admin banner's text for a level; None at `ok`."""
    if state == LEVEL_EXPIRED:
        return f"The public page's certificate for {name} has expired. Visitors see a warning."
    if state == LEVEL_WARNING:
        return f"Renewing the public page's certificate for {name} has failed; it expires soon."
    return None
