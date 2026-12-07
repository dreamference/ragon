"""The user's own domain for the public page (PUBLIC_WEB row PW5): resolution check, certificate, two names.

Stand-in resolver, stand-in authority (`tests/public_web_acme_standin.py`), no socket, no real name.
"""

import time
from pathlib import Path

import pytest

from dreamference.remote.remote_public_acme_error import AcmeError
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_certificate import PublicWebCertificate
from dreamference.remote.remote_public_web_domain import (
    DomainRefusedError,
    PublicNames,
    check_resolution,
    refuse_name,
)
from dreamference.remote.remote_public_web_rules import DAY_S
from dreamference.remote.remote_public_web_store import TOKEN, PublicWebStore
from tests.public_web_acme_standin import BASE, StandInAuthority

PROJECT = "alice.example.org"
OWN = "chat.example.net"
BOX = "8.8.4.4"
BOX6 = "2606:4700:4700::1111"
OTHER = "8.8.8.8"
# Built from parts: this file carries no literal private address.
PRIVATE = ".".join(["10", "0", "0", "5"])
LOOPBACK = ".".join(["127", "0", "0", "1"])


class Rig:
    """A node's folders, a stand-in DNS, a stand-in authority and the code under test."""

    def __init__(self, tmp_path: Path) -> None:
        self.now = time.time()
        self.store = PublicWebStore(tmp_path / "web-public")
        self.dns: dict[str, list[str]] = {OWN: [BOX], PROJECT: [BOX]}
        self.lookups: list[str] = []
        self.airgap = "off"
        self.box = [BOX]
        self.authority = StandInAuthority(self.fetch, lambda: self.now)
        self.certificate = PublicWebCertificate(
            self.store,
            self.authority,
            airgapped=lambda: self.airgap,
            clock=lambda: self.now,
            sleep=lambda _s: None,
            directory=f"{BASE}/directory",
        )
        self.names = PublicNames(
            self.store,
            self.certificate,
            lambda: self.box,
            self.resolve,
            ["names.project.test.invalid", "project.example.org"],
        )

    def resolve(self, name: str) -> list[str]:
        self.lookups.append(name)
        if name not in self.dns:
            raise OSError("NXDOMAIN")
        return self.dns[name]

    def fetch(self, name: str, token: str) -> str | None:
        """The box's port-80 route: the node's challenge file, for a name the node serves."""
        if name not in self.dns or not TOKEN.fullmatch(token):
            return None
        path = self.store.challenge_folder() / token
        return path.read_text() if path.is_file() else None

    def requests(self) -> int:
        return len(self.authority.log)


@pytest.fixture
def rig(tmp_path: Path) -> Rig:
    return Rig(tmp_path)


# -- the resolution check -----------------------------------------------------------------------


def test_a_name_that_resolves_to_the_box_gets_a_certificate_and_is_served(rig: Rig) -> None:
    assert rig.names.add_own_domain(OWN) == OWN
    assert rig.store.serving(OWN, staging=False)
    assert [(s.name, s.kind) for s in rig.names.served()] == [(OWN, "own")]
    assert rig.lookups == [OWN]


@pytest.mark.parametrize(
    ("answer", "why"),
    [
        (None, "does not resolve"),
        ([], "does not resolve"),
        ([OTHER], "not your box"),
        ([BOX, OTHER], "not your box"),
        (["not-an-address"], "not an address"),
        ([LOOPBACK], "not your box"),
        ([PRIVATE], "not your box"),
    ],
)
def test_a_name_that_does_not_resolve_to_the_box_is_refused_before_the_authority(
    rig: Rig, answer: list[str] | None, why: str
) -> None:
    if answer is None:
        del rig.dns[OWN]
    else:
        rig.dns[OWN] = answer
    with pytest.raises(DomainRefusedError, match=why):
        rig.names.add_own_domain(OWN)
    assert rig.requests() == 0, "the authority is never asked"
    assert rig.store.names() == {"project": None, "own": None}
    assert rig.names.served() == []
    assert not (rig.store.root / "production" / OWN).exists()


def test_every_address_must_be_the_boxs_and_a_mapped_ipv6_is_its_ipv4(rig: Rig) -> None:
    rig.box = [BOX, BOX6]
    rig.dns[OWN] = [BOX, BOX6, f"::ffff:{BOX}"]
    assert check_resolution(OWN, rig.box, rig.resolve) == {BOX, BOX6}
    rig.dns[OWN] = [BOX, "2606:4700:4700::1001"]
    with pytest.raises(DomainRefusedError):
        check_resolution(OWN, rig.box, rig.resolve)


@pytest.mark.parametrize("box", [[], [PRIVATE], [LOOPBACK], ["nonsense"], ["fd00::2"]])
def test_an_unknown_or_non_public_box_address_refuses(rig: Rig, box: list[str]) -> None:
    rig.box = box
    rig.dns[OWN] = box or [BOX]
    with pytest.raises(DomainRefusedError):
        rig.names.add_own_domain(OWN)
    assert rig.requests() == 0
    assert rig.lookups == [], "nothing is looked up without a public box address"


@pytest.mark.parametrize(
    "name",
    [
        "",
        "localhost",
        "single",
        "203.0.113.9",
        "*.example.net",
        "bad name.example.net",
        "host.local",
        "printer.lan",
        "x.internal",
        "a.home.arpa",
        "abc.onion",
        "box.example",
        "chat.example.net.",
        "http://chat.example.net",
        "chat.example.net/",
        "chat..example.net",
        "-a.example.net",
        "x" * 64 + ".example.net",
        "names.project.test.invalid",
        "chat.project.example.org",
        "project.example.org",
    ],
)
def test_a_name_that_is_not_a_plain_public_domain_is_refused_before_any_lookup(
    rig: Rig, name: str
) -> None:
    with pytest.raises(DomainRefusedError):
        rig.names.add_own_domain(name)
    assert rig.lookups == []
    assert rig.requests() == 0


def test_the_name_is_normalised_but_never_widened() -> None:
    assert refuse_name("chat.example.net", []) == "chat.example.net"
    with pytest.raises(DomainRefusedError):
        refuse_name(
            "Chat.example.net", []
        )  # the caller lower-cases; the check itself does not guess
    with pytest.raises(DomainRefusedError):
        refuse_name(" chat.example.net", [])


def test_the_caller_lower_cases_and_strips(rig: Rig) -> None:
    assert rig.names.add_own_domain("  CHAT.Example.NET ") == OWN


def test_the_air_gap_stops_the_lookup_and_the_authority(rig: Rig) -> None:
    rig.airgap = "on"
    with pytest.raises(DomainRefusedError, match="airgapped"):
        rig.names.add_own_domain(OWN)
    assert rig.lookups == [] and rig.requests() == 0

    def broken() -> str:
        raise OSError("cannot read")

    rig.names.airgapped = broken
    with pytest.raises(DomainRefusedError, match="cannot be read"):
        rig.names.add_own_domain(OWN)
    assert rig.lookups == [] and rig.requests() == 0


def test_only_the_name_is_looked_up_and_nothing_goes_to_the_project(rig: Rig) -> None:
    rig.names.add_own_domain(OWN)
    # The one resolver call is for the user's own name; the authority sees HTTPS only and no project URL.
    assert rig.lookups == [OWN]
    assert all(url.startswith(BASE) for _, url in rig.authority.log)
    # There is no DNS challenge: the only challenge type the client takes is the HTTP one.
    rig.authority.knobs.offer_http01 = False
    rig.dns[OWN] = [BOX]
    rig.store.save_names(None, None)
    with pytest.raises(AcmeError, match="HTTP-01"):
        rig.certificate.obtain(OWN)


# -- the certificate ----------------------------------------------------------------------------


def test_a_failed_issue_leaves_no_served_name(rig: Rig) -> None:
    rig.authority.knobs.stay_pending = True
    with pytest.raises(AcmeError):
        rig.names.add_own_domain(OWN)
    assert rig.store.names() == {"project": None, "own": None}
    assert rig.names.served() == []
    assert not list(rig.store.challenge_folder().iterdir()), "no challenge answer is left behind"


def test_a_certificate_for_another_name_is_never_installed(rig: Rig) -> None:
    rig.authority.knobs.cert_name = PROJECT
    with pytest.raises(AcmeError):
        rig.names.add_own_domain(OWN)
    assert rig.store.names()["own"] is None
    assert rig.store.serving(OWN, staging=False) is None


def test_a_name_with_no_installed_certificate_is_never_listed(rig: Rig) -> None:
    rig.store.save_names(None, OWN)
    assert rig.names.served() == []
    with pytest.raises(DomainRefusedError):
        rig.names.set_project_name(PROJECT)


# -- two names at once --------------------------------------------------------------------------


def test_the_project_name_and_the_own_domain_are_served_together(rig: Rig) -> None:
    rig.certificate.obtain(PROJECT)
    rig.names.set_project_name(PROJECT)
    rig.names.add_own_domain(OWN)
    served = rig.names.served()
    assert [(s.name, s.kind) for s in served] == [(PROJECT, "project"), (OWN, "own")]
    assert served[0].pair != served[1].pair, "each name has its own key and chain"
    assert rig.store.serving(PROJECT, staging=False) != rig.store.serving(OWN, staging=False)
    for item in served:
        assert Path(item.pair).parent.name == item.name
    assert rig.store.names() == {"project": PROJECT, "own": OWN}


def test_at_most_one_own_domain_and_never_the_project_name_again(rig: Rig) -> None:
    rig.dns["other.example.net"] = [BOX]
    rig.names.add_own_domain(OWN)
    with pytest.raises(DomainRefusedError, match="already your own"):
        rig.names.add_own_domain("other.example.net")
    assert [s.name for s in rig.names.served()] == [OWN]
    rig.certificate.obtain(PROJECT)
    rig.names.set_project_name(PROJECT)
    with pytest.raises(DomainRefusedError, match="project's name"):
        rig.names.add_own_domain(PROJECT)
    rig.names.remove_own_domain()
    assert [s.name for s in rig.names.served()] == [PROJECT]
    rig.names.add_own_domain("other.example.net")
    assert [s.name for s in rig.names.served()] == [PROJECT, "other.example.net"]


def test_the_own_domain_cannot_also_become_the_project_name(rig: Rig) -> None:
    rig.names.add_own_domain(OWN)
    with pytest.raises(DomainRefusedError, match="already served"):
        rig.names.set_project_name(OWN)


def test_an_odd_names_record_reads_as_no_names(rig: Rig) -> None:
    rig.store.save_names(None, OWN)
    for text in ("{not json", "[]", '{"project": 5, "own": "bad name"}'):
        (rig.store.root / "names.json").write_text(text)
        assert rig.store.names() == {"project": None, "own": None}
    with pytest.raises(PublicRouteError):
        rig.store.save_names("bad name", None)


# -- renewal ------------------------------------------------------------------------------------


def test_each_name_is_renewed_on_its_own_and_a_name_moved_away_is_not_renewed(rig: Rig) -> None:
    rig.certificate.obtain(PROJECT)
    rig.names.set_project_name(PROJECT)
    rig.names.add_own_domain(OWN)
    assert rig.names.renew() == {PROJECT: "kept", OWN: "kept"}

    rig.now += 70 * DAY_S  # past two thirds of the 90 days
    before = rig.store.serving(OWN, staging=False)
    rig.dns[OWN] = [OTHER]  # the user's record now points elsewhere
    count = rig.requests()
    result = rig.names.renew()
    assert result == {PROJECT: "renewed", OWN: "refused"}
    assert rig.store.serving(OWN, staging=False) == before, "the kept certificate keeps serving"
    assert rig.requests() > count

    rig.dns[OWN] = [BOX]
    assert rig.names.renew()[OWN] == "renewed"
    assert rig.store.serving(OWN, staging=False) != before


def test_the_air_gap_refuses_every_renewal(rig: Rig) -> None:
    rig.names.add_own_domain(OWN)
    rig.now += 80 * DAY_S
    rig.airgap = "on"
    count = rig.requests()
    assert rig.names.renew() == {OWN: "refused"}
    assert rig.requests() == count
