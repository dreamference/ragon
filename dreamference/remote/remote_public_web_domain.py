"""The user's own domain for the public page (PUBLIC_WEB row PW5, PW-20 to PW-22).

`ragon-admin web public domain <name>` (the command is a later row) calls `PublicNames.add_own_domain`:

1. The name must be a plain public host name of the user's own: not an address, not a single label, not
   a private-use suffix, not under the project's own subdomain service (those names go through the
   service, PW-17).
2. It must resolve (A, AAAA, or a CNAME the resolver follows) and **every** address it resolves to must
   be the box's. A name that resolves to nothing, fails to resolve, or resolves to even one address that
   is not the box is refused before the authority is asked: the HTTP challenge would fail at best, and
   at worst answer for someone else's host (fail closed). The same check runs again before each renewal.
3. Only then is a certificate asked for, by the HTTP challenge through the box's port 80 route (PW-21,
   the only way; there is no DNS challenge in 0.9.11). Nothing is sent to the project: this module has no
   client for its service and its resolver is given the one name only.
4. The name is recorded as served only after the certificate is installed.

Up to two names are served at once, the project's and one of the user's own (PW-22), each with its own
certificate folder; `served` is the list the listener is configured from, and a name with no installed
certificate is never in it.

At `/airgapped on`, or when the level cannot be read, nothing here resolves or asks (PW-27).
"""

import ipaddress
import socket
from collections.abc import Callable, Iterable
from itertools import islice
from typing import Final

from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_certificate import PublicWebCertificate
from dreamference.remote.remote_public_web_domain_refused_error import DomainRefusedError
from dreamference.remote.remote_public_web_served import Served
from dreamference.remote.remote_public_web_store import MAX_NAME, PublicWebStore, valid_name

AIRGAPPED_OFF: Final[str] = "off"
# Names that never reach the public internet: an authority cannot validate them and a resolver on the
# user's network may answer for them with a private address.
PRIVATE_SUFFIXES: Final[tuple[str, ...]] = (
    "local",
    "localhost",
    "internal",
    "lan",
    "home",
    "corp",
    "intranet",
    "home.arpa",
    "onion",
    "invalid",
    "test",
    "example",
    "arpa",
)
MIN_LABELS: Final[int] = 2
KIND_OWN: Final[str] = "own"

MAX_ADDRESSES: Final[int] = 64
MAX_ADDRESS_TEXT: Final[int] = 64
MAX_PROJECT_DOMAINS: Final[int] = 64

Resolver = Callable[[str], Iterable[str]]


def system_resolver(name: str) -> list[str]:
    """The addresses the system's resolver gives `name` (CNAMEs followed); raises OSError on none."""
    entries = socket.getaddrinfo(name, 443, type=socket.SOCK_STREAM)
    if len(entries) > MAX_ADDRESSES:
        raise DomainRefusedError("too many DNS answers")
    return sorted({str(info[4][0]) for info in entries})


def _address(text: str) -> str | None:
    """`text` as a normalised IP address (an IPv4-mapped IPv6 address as the IPv4 one), None otherwise."""
    try:
        address = ipaddress.ip_address(text.split("%", 1)[0])
    except ValueError:
        return None
    if isinstance(address, ipaddress.IPv6Address) and address.ipv4_mapped is not None:
        return str(address.ipv4_mapped)
    return str(address)


def is_public_address(address: ipaddress.IPv4Address | ipaddress.IPv6Address) -> bool:
    """Whether `address` is one the public internet routes (the one classification the box check uses)."""
    return address.is_global


def _box_addresses(addresses: Iterable[str]) -> frozenset[str]:
    """The box's addresses, normalised; refuses an empty list, a bad entry and a non-public address."""
    kept: set[str] = set()
    for index, text in enumerate(addresses):
        if index >= MAX_ADDRESSES:
            raise DomainRefusedError("too many box addresses")
        normal = _address(text) if isinstance(text, str) and len(text) <= MAX_ADDRESS_TEXT else None
        if normal is None or not is_public_address(ipaddress.ip_address(normal)):
            raise DomainRefusedError("the box's address is not a public IP address")
        kept.add(normal)
    if not kept:
        raise DomainRefusedError("the box's public address is not known")
    return frozenset(kept)


def refuse_name(name: str, project_domains: Iterable[str]) -> str:
    """The name in its checked form, or a `DomainRefusedError`; looks at the text only."""
    if not isinstance(name, str) or not valid_name(name):
        raise DomainRefusedError("not a usable domain name")
    labels = name.split(".")
    if len(labels) < MIN_LABELS:
        raise DomainRefusedError(f"{name} is not a public domain name (it has no dot)")
    for suffix in PRIVATE_SUFFIXES:
        if name == suffix or name.endswith("." + suffix):
            raise DomainRefusedError(f"{name} is not a public domain name (.{suffix})")
    if any(label.startswith("xn--") and len(label) == len("xn--") for label in labels):
        raise DomainRefusedError("not a usable domain name")
    for domain in project_domains:
        root = domain.strip().lower().rstrip(".")
        if root and (name == root or name.endswith("." + root)):
            raise DomainRefusedError(
                f"{name} is under the project's own names: claim it with `name claim`"
            )
    return name


def check_resolution(name: str, box: Iterable[str], resolver: Resolver) -> frozenset[str]:
    """The addresses `name` resolves to, all of them the box's; raises `DomainRefusedError` otherwise."""
    expected = _box_addresses(box)
    try:
        answers = list(islice(resolver(name), MAX_ADDRESSES + 1))
    except (OSError, ValueError, RuntimeError) as error:
        raise DomainRefusedError(f"{name} does not resolve: no certificate is asked for") from error
    if len(answers) > MAX_ADDRESSES:
        raise DomainRefusedError("too many DNS answers")
    resolved: set[str] = set()
    for text in answers:
        normal = _address(text) if isinstance(text, str) and len(text) <= MAX_ADDRESS_TEXT else None
        if normal is None:
            raise DomainRefusedError(f"{name} resolved to something that is not an address")
        resolved.add(normal)
    if not resolved:
        raise DomainRefusedError(f"{name} does not resolve: no certificate is asked for")
    foreign = resolved - expected
    if foreign:
        raise DomainRefusedError(
            f"{name} resolves to an address that is not your box's ({len(foreign)} of "
            f"{len(resolved)}); point its record at the box and try again"
        )
    return frozenset(resolved)


class PublicNames:
    """The names one node serves: its project name and at most one domain of the user's own."""

    def __init__(
        self,
        store: PublicWebStore,
        certificate: PublicWebCertificate,
        box_addresses: Callable[[], Iterable[str]],
        resolver: Resolver = system_resolver,
        project_domains: Iterable[str] = (),
        *,
        staging: bool = False,
    ) -> None:
        """`box_addresses` gives the box's public addresses now (read when needed, never cached)."""
        self.store = store
        self.certificate = certificate
        self.box_addresses = box_addresses
        self.resolver = resolver
        self.airgapped: Callable[[], str] = certificate.airgapped
        self.project_domains = tuple(islice(project_domains, MAX_PROJECT_DOMAINS + 1))
        if len(self.project_domains) > MAX_PROJECT_DOMAINS or any(
            len(domain) > MAX_NAME + 1 for domain in self.project_domains
        ):
            raise DomainRefusedError("project domain list exceeds its limit")
        self.staging = staging

    def _refuse_when_airgapped(self) -> None:
        try:
            current = self.airgapped()
        except (OSError, ValueError, RuntimeError) as error:
            raise DomainRefusedError(
                "the air-gap level cannot be read; nothing is resolved or asked"
            ) from error
        if current != AIRGAPPED_OFF:
            raise DomainRefusedError("/airgapped is on: nothing is resolved or asked")

    def check(self, name: str) -> str:
        """Every check that comes before the authority: text, air-gap level, resolution."""
        checked = refuse_name(
            name.strip().lower() if isinstance(name, str) else name, self.project_domains
        )
        self._refuse_when_airgapped()
        check_resolution(checked, self.box_addresses(), self.resolver)
        return checked

    def set_project_name(self, name: str) -> None:
        """Records the project name as served once its certificate is installed."""
        if not valid_name(name):
            raise DomainRefusedError(f"not a usable name: {name!r}")
        if self.store.serving(name, staging=self.staging) is None:
            raise DomainRefusedError(f"no certificate is installed for {name}: it is not served")
        with self.store.names_lock():  # read, check and write as one step: no update is lost
            names = self.store.names()
            if names["own"] == name:
                raise DomainRefusedError(f"{name} is already served as your own domain")
            self.store.save_names(name, names["own"])

    def add_own_domain(self, name: str) -> str:
        """Checks `name`, gets its certificate by the HTTP challenge and serves it; returns the name.

        The record changes only after the certificate is installed; any refusal or failure leaves the
        names (and the certificates) as they were.
        """
        checked = self.check(name)
        names = self.store.names()
        if names["project"] == checked:
            raise DomainRefusedError(f"{checked} is already served as the project's name")
        if names["own"] is not None and names["own"] != checked:
            raise DomainRefusedError(
                f"{names['own']} is already your own domain; remove it before adding another"
            )
        # Port 80 serves only names it knows: until the certificate is installed this one is not
        # among them, so it is marked as a challenge-only host for the exchange and unmarked on every exit.
        with self.store.issuing(checked):
            self.certificate.obtain(checked, staging=self.staging)
        with self.store.names_lock():
            # The names may have changed during the exchange (another process): decide again on the
            # record as it is now, never save the one read before.
            names = self.store.names()
            if names["project"] == checked:
                raise DomainRefusedError(f"{checked} is already served as the project's name")
            if names["own"] is not None and names["own"] != checked:
                raise DomainRefusedError(
                    f"{names['own']} is already your own domain; remove it before adding another"
                )
            self.store.save_names(names["project"], checked)
        return checked

    def remove_own_domain(self) -> None:
        """Stops serving the user's own domain (its folder is left for the user to delete)."""
        with self.store.names_lock():
            names = self.store.names()
            self.store.save_names(names["project"], None)

    def renew(self) -> dict[str, str]:
        """Renews each served name when due; an own domain that no longer resolves to the box is `refused`."""
        names = self.store.names()
        result: dict[str, str] = {}
        for kind, name in names.items():
            if name is None:
                continue
            if kind == KIND_OWN:
                try:
                    self.check(name)
                except PublicRouteError:
                    result[name] = "refused"  # the kept certificate keeps serving; nothing is asked
                    continue
            result[name] = self.certificate.renew_if_due(name, staging=self.staging)
        return result

    def served(self) -> list[Served]:
        """The names the listener serves: recorded and with an installed certificate, project first."""
        out: list[Served] = []
        for kind, name in self.store.names().items():
            if name is None or self.store.serving(name, staging=self.staging) is None:
                continue
            folder = self.store.folder(name, staging=self.staging)
            out.append(Served(name, kind, str(folder / "serving.pem")))
        return out


__all__ = [
    "DomainRefusedError",
    "PublicNames",
    "Served",
    "check_resolution",
    "refuse_name",
    "system_resolver",
]
