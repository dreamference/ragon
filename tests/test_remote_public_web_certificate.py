"""The public page's certificate (PUBLIC_WEB row PW3): ACME against a stand-in authority.

No socket, no real authority, no real name: the authority is `StandInAuthority`, the route's
answer to the HTTP-01 fetch is read from the node's own challenge folder, the clock is the test's.
"""

import json
import re
import stat
import sys
import threading
import time
from pathlib import Path

import pytest
from cryptography import x509

from dreamference.remote import remote_public_acme as acme
from dreamference.remote.remote_public_acme import AcmeClient, load_account_key
from dreamference.remote.remote_public_acme_error import AcmeError
from dreamference.remote.remote_public_acme_http import MAX_BODY, UrllibTransport
from dreamference.remote.remote_public_acme_no_redirect import _NoRedirect
from dreamference.remote.remote_public_acme_response import AcmeResponse
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_caa import CaaRecord, wanted
from dreamference.remote.remote_public_web_certificate import PublicWebCertificate
from dreamference.remote.remote_public_web_notice import TEXT_LIMIT
from dreamference.remote.remote_public_web_rules import DAY_S
from dreamference.remote.remote_public_web_store import STATE_FIELDS, TOKEN, PublicWebStore
from dreamference.remote.remote_settings import ACME_PRODUCTION, ACME_STAGING
from tests.public_web_acme_standin import BASE, StandInAuthority
from tests.test_remote_public_web_dns import NAME as HOST
from tests.test_remote_public_web_dns import UNSOUND, caa, serving, zone

GOLDEN = Path(__file__).parent.parent / "ragon-rs" / "web" / "vectors" / "public-web-cert"
NAME = "alice.example.org"
DIRECTORY = f"{BASE}/directory"


class Rig:
    """A node's folders, a clock, a stand-in authority and the code under test."""

    def __init__(self, tmp_path: Path) -> None:
        self.now = time.time()
        self.store = PublicWebStore(tmp_path / "web-public")
        self.name = NAME
        self.answers: list[tuple[str, str | None]] = []
        self.airgap = "off"
        self.authority = StandInAuthority(self.fetch, lambda: self.now)
        self.slept: list[float] = []
        self.caa = [wanted(f"{BASE}/acct/1")]
        self.certificate = PublicWebCertificate(
            self.store,
            self.authority,
            airgapped=lambda: self.airgap,
            clock=lambda: self.now,
            sleep=self.slept.append,
            directory=DIRECTORY,
        )
        self.certificate.read_caa = lambda name: self.caa

    def fetch(self, name: str, token: str) -> str | None:
        """What the box's port 80 route returns for the challenge path: the node's challenge file."""
        assert name == self.name
        if not TOKEN.fullmatch(token):
            return None
        path = self.store.challenge_folder() / token
        text = path.read_text() if path.is_file() else None
        self.answers.append((token, text))
        return text


@pytest.fixture
def rig(tmp_path_factory: pytest.TempPathFactory) -> Rig:
    return Rig(tmp_path_factory.mktemp("cert"))


def pending(rig: Rig) -> list[Path]:
    folder = rig.store.challenge_folder()
    return list(folder.iterdir()) if folder.exists() else []


def orders(rig: Rig) -> int:
    """How many orders the authority was asked for, granted or not."""
    return sum(url.endswith("/newOrder") for _, url in rig.authority.log)


def mode(path: Path) -> int:
    return stat.S_IMODE(path.lstat().st_mode)


# -- issuing ----------------------------------------------------------------------------------


def test_staging_certificate_is_issued_through_the_challenge_and_installed(rig: Rig) -> None:
    issued = rig.certificate.obtain(NAME, staging=True)

    folder = rig.store.folder(NAME, staging=True)
    pem = (folder / "serving.pem").read_bytes()
    assert pem.startswith(b"-----BEGIN PRIVATE KEY-----")
    leaf = x509.load_pem_x509_certificates(pem)[0]
    assert [str(n.value) for n in leaf.subject] == [NAME]
    assert issued.chain_pem in pem
    # The answer the authority fetched is "token.thumbprint", as the route serves it.
    ((token, text),) = rig.answers
    assert re.fullmatch(re.escape(token) + r"\.[A-Za-z0-9_-]{43}", text or "")
    # Nothing is left in the challenge folder; the route serves nothing once the challenge is over.
    assert pending(rig) == []
    # Staging and production are separate folders.
    assert not (rig.store.root / "production" / NAME).exists()
    assert rig.store.serving(NAME, staging=False) is None
    # Secrets are 0600 in 0700 folders.
    if sys.platform != "win32":  # Windows has no POSIX mode bits.
        assert mode(rig.store.root) == 0o700
        assert mode(folder) == 0o700
        assert mode(folder / "serving.pem") == 0o600
    if sys.platform != "win32":  # Windows has no POSIX mode bits.
        assert mode(rig.store.root / "staging" / "account.key") == 0o600
    assert not [p for p in rig.store.root.rglob("*") if p.name.endswith(".new")]


def test_a_long_valid_name_is_requested_by_san_only_and_issued(rig: Rig) -> None:
    # Over 64 bytes (no common name) yet short enough that the name's own folder stays under
    # Windows' 260-character path limit (LongPathsEnabled=0) beneath the temp directory.
    long_name = ".".join(["a" * 60, "a" * 20]) + ".example.org"
    assert 64 < len(long_name) <= 253
    rig.name = long_name
    rig.certificate.obtain(long_name, staging=True)

    (csr,) = rig.authority.csrs
    assert list(csr.subject) == []  # a common name over 64 bytes is not allowed
    names = csr.extensions.get_extension_for_class(x509.SubjectAlternativeName).value
    assert names.get_values_for_type(x509.DNSName) == [long_name]
    assert rig.store.serving(long_name, staging=True) is not None


def test_the_common_name_is_kept_up_to_64_bytes_and_dropped_beyond(rig: Rig) -> None:
    rig.certificate.obtain(NAME, staging=True)
    (csr,) = rig.authority.csrs
    assert [str(n.value) for n in csr.subject] == [NAME]
    # Exactly 64 bytes still has a common name; 65 has none.
    for size, expected in ((64, 1), (65, 0)):
        name = ".".join(["b" * 60, "b" * (size - 61)])
        assert len(name) == size
        rig.name = name
        rig.certificate.obtain(name, staging=True)
        assert len(list(rig.authority.csrs[-1].subject)) == expected


def test_the_state_record_has_the_golden_fields_and_no_secret(rig: Rig) -> None:
    rig.certificate.obtain(NAME, staging=True)
    record = rig.store.state(NAME, staging=True)
    golden = json.loads((GOLDEN / "state.json").read_text())
    assert sorted(record or {}) == sorted(golden) == sorted(STATE_FIELDS)
    assert record["renewal_failed"] is False
    assert "PRIVATE" not in (rig.store.folder(NAME, staging=True) / "state.json").read_text()


def test_every_request_to_the_authority_is_https_and_signed_with_the_account(rig: Rig) -> None:
    rig.certificate.obtain(NAME)
    assert all(url.startswith("https://") for _, url in rig.authority.log)
    assert [m for m, u in rig.authority.log if m == "POST" and u.endswith("newAccount")]


def test_the_authority_urls_are_the_production_and_staging_services() -> None:
    assert acme.directory_url(staging=False) == ACME_PRODUCTION
    assert acme.directory_url(staging=True) == ACME_STAGING
    assert ACME_STAGING != ACME_PRODUCTION


def test_a_bad_nonce_is_retried_once(rig: Rig) -> None:
    rig.authority.knobs.bad_nonce_first = True
    rig.certificate.obtain(NAME)
    assert rig.store.serving(NAME, staging=False)


def test_the_account_key_is_kept_and_reused(rig: Rig) -> None:
    first = load_account_key(rig.store, staging=False)
    second = load_account_key(rig.store, staging=False)
    assert first.private_numbers() == second.private_numbers()
    other = load_account_key(rig.store, staging=True)
    assert other.private_numbers() != first.private_numbers()


# -- refusals: nothing is installed -----------------------------------------------------------


@pytest.mark.parametrize(
    ("knob", "value"),
    [
        ("authz_name", "someone-else.example.org"),
        ("offer_http01", False),
        ("cert_name", "someone-else.example.org"),
        ("foreign_key", True),
        ("not_before_offset_s", 3600),
        ("fail_new_order", True),
        ("redirect_account", True),
        ("null_challenges", True),
        ("token", "../../etc/passwd"),
        ("token", "a/b"),
        ("token", ""),
    ],
)
def test_an_unacceptable_answer_installs_nothing(rig: Rig, knob: str, value: object) -> None:
    setattr(rig.authority.knobs, knob, value)
    with pytest.raises(AcmeError):
        rig.certificate.obtain(NAME)
    assert rig.store.serving(NAME, staging=False) is None
    assert rig.store.state(NAME, staging=False) is None
    assert pending(rig) == []
    assert not (rig.store.root.parent / "etc").exists()


def test_a_lifetime_of_zero_or_a_past_certificate_is_refused(rig: Rig) -> None:
    rig.authority.knobs.lifetime_days = 0
    with pytest.raises(AcmeError):
        rig.certificate.obtain(NAME)
    assert rig.store.serving(NAME, staging=False) is None


def test_a_challenge_the_route_does_not_answer_fails_and_cleans_up(rig: Rig) -> None:
    rig.fetch = lambda name, token: None  # type: ignore[method-assign]
    rig.authority.fetch = rig.fetch
    with pytest.raises(AcmeError, match="invalid"):
        rig.certificate.obtain(NAME)
    assert pending(rig) == []
    assert rig.store.serving(NAME, staging=False) is None


def test_an_authority_that_never_finishes_is_given_up_on(rig: Rig) -> None:
    rig.authority.knobs.stay_pending = True
    with pytest.raises(AcmeError, match="in time"):
        rig.certificate.obtain(NAME)
    assert len(rig.slept) == acme.POLL_ATTEMPTS
    assert pending(rig) == []


def test_an_authorisation_that_is_already_valid_needs_no_answer(rig: Rig) -> None:
    rig.authority.knobs.pre_valid = True
    rig.certificate.obtain(NAME)
    assert rig.answers == []


def test_a_plain_http_authority_is_refused_before_any_request(rig: Rig) -> None:
    with pytest.raises(AcmeError):
        AcmeClient(
            "http://ca.test/directory", rig.authority, load_account_key(rig.store, staging=False)
        )
    assert rig.authority.log == []


def test_the_real_transport_refuses_plain_http_and_a_redirect_is_not_followed() -> None:
    with pytest.raises(AcmeError):
        UrllibTransport().request("GET", "http://ca.test/directory", None, {})
    assert _NoRedirect().redirect_request() is None


def test_a_name_that_is_not_a_host_name_is_refused(rig: Rig) -> None:
    for bad in (
        "",
        "UPPER.example.org",
        "a b.example.org",
        "10.0.0.1",
        "*.example.org",
        "-a.example.org",
        "a..b",
    ):
        with pytest.raises((AcmeError, PublicRouteError)):
            rig.certificate.obtain(bad)
    assert rig.authority.log == []


def test_an_oversized_or_non_json_answer_is_refused(rig: Rig) -> None:
    class Big:
        def request(
            self, method: str, url: str, body: bytes | None, headers: dict[str, str]
        ) -> AcmeResponse:
            return AcmeResponse(200, {}, b"x" * (MAX_BODY + 1))

    client = AcmeClient(DIRECTORY, Big(), load_account_key(rig.store, staging=False))
    with pytest.raises(AcmeError, match="too large"):
        client.directory()

    class Junk(Big):
        def request(
            self, method: str, url: str, body: bytes | None, headers: dict[str, str]
        ) -> AcmeResponse:
            return AcmeResponse(200, {}, b"<html>")

    with pytest.raises(AcmeError, match="JSON"):
        AcmeClient(DIRECTORY, Junk(), load_account_key(rig.store, staging=False)).directory()


# -- air-gap (PW-27) --------------------------------------------------------------------------


def test_at_airgapped_on_the_authority_is_never_asked(rig: Rig) -> None:
    rig.airgap = "on"
    with pytest.raises(PublicRouteError, match="airgapped"):
        rig.certificate.obtain(NAME)
    assert rig.certificate.renew_if_due(NAME) == "refused"
    assert rig.authority.log == []


@pytest.mark.parametrize("answer", ["", "maybe", "OFF", None])
def test_an_unreadable_or_unknown_level_counts_as_on(rig: Rig, answer: object) -> None:
    rig.certificate.airgapped = lambda: answer  # type: ignore[assignment,return-value]
    with pytest.raises(PublicRouteError):
        rig.certificate.obtain(NAME)

    def broken() -> str:
        raise OSError("no ragon")

    rig.certificate.airgapped = broken
    with pytest.raises(PublicRouteError):
        rig.certificate.obtain(NAME)
    assert rig.authority.log == []


# -- renewal ----------------------------------------------------------------------------------


def test_a_certificate_is_kept_until_a_third_of_its_life_remains(rig: Rig) -> None:
    rig.certificate.obtain(NAME)
    before = rig.store.serving(NAME, staging=False)
    asked = orders(rig)
    rig.now += 59 * DAY_S
    assert rig.certificate.renew_if_due(NAME) == "kept"
    assert orders(rig) == asked  # only the account is asked, for the CAA records
    rig.now += 2 * DAY_S  # 61 days of 90: less than a third remains
    assert rig.certificate.renew_if_due(NAME) == "renewed"
    after = rig.store.serving(NAME, staging=False)
    assert after != before
    assert (rig.store.state(NAME, staging=False) or {})["renewal_failed"] is False


def test_a_renewal_with_no_certificate_yet_obtains_one(rig: Rig) -> None:
    assert rig.certificate.renew_if_due(NAME) == "renewed"
    assert rig.certificate.report(NAME) is not None


def test_a_failed_renewal_keeps_the_working_certificate_and_says_so(rig: Rig) -> None:
    rig.certificate.obtain(NAME)
    before = rig.store.serving(NAME, staging=False)
    rig.now += 70 * DAY_S
    rig.authority.knobs.fail_new_order = True
    assert rig.certificate.renew_if_due(NAME) == "failed"
    assert rig.store.serving(NAME, staging=False) == before
    record = rig.store.state(NAME, staging=False) or {}
    assert record["renewal_failed"] is True
    assert "rateLimited" in record["last_error"]
    rig.authority.knobs.fail_new_order = False
    assert rig.certificate.renew_if_due(NAME) == "renewed"
    assert (rig.store.state(NAME, staging=False) or {})["renewal_failed"] is False


def test_a_failed_renewal_warns_14_days_before_expiry(rig: Rig) -> None:
    rig.certificate.obtain(NAME)
    rig.authority.knobs.fail_new_order = True
    rig.now += 70 * DAY_S
    rig.certificate.renew_if_due(NAME)
    report = rig.certificate.report(NAME)
    assert report is not None and report.level == "ok"  # 20 days left
    rig.now += 7 * DAY_S  # 13 days left
    report = rig.certificate.report(NAME)
    assert report is not None
    assert report.level == "warning"
    assert report.lines[0].startswith("WARNING")
    assert report.banner and report.notice is None


# -- expiry (PW-24, owner answer Q110) --------------------------------------------------------


def test_an_expired_certificate_keeps_serving_and_is_reported_loudly(rig: Rig) -> None:
    rig.certificate.obtain(NAME)
    kept = rig.store.serving(NAME, staging=False)
    rig.authority.knobs.fail_new_order = True
    rig.now += 91 * DAY_S
    assert rig.certificate.renew_if_due(NAME) == "failed"
    # Never removed, never emptied: the listener keeps the expired certificate.
    assert rig.store.serving(NAME, staging=False) == kept

    report = rig.certificate.report(NAME)
    assert report is not None
    assert report.level == "expired"
    assert report.lines[0].startswith("EXPIRED")
    assert report.banner and "expired" in report.banner
    assert report.notice


def test_the_notice_comes_once_at_expiry_and_once_a_day_after(rig: Rig) -> None:
    rig.certificate.obtain(NAME)
    rig.authority.knobs.fail_new_order = True
    rig.now += 91 * DAY_S
    rig.certificate.renew_if_due(NAME)
    sent = 0
    for _hour in range(24 * 5):
        report = rig.certificate.report(NAME)
        assert report is not None
        if report.notice:
            sent += 1
            rig.certificate.notice_sent(NAME)
        rig.now += 3600
    assert sent == 5  # day 0 (at expiry) and four more in the next 119 hours


def test_a_valid_certificate_clears_the_expired_notice(rig: Rig) -> None:
    rig.certificate.obtain(NAME)
    rig.now += 100 * DAY_S
    assert rig.certificate.renew_if_due(NAME) == "renewed"
    report = rig.certificate.report(NAME)
    assert report is not None
    assert (report.level, report.banner, report.notice) == ("ok", None, None)
    assert (rig.store.state(NAME, staging=False) or {})["last_notice"] is None


def test_no_certificate_means_no_report(rig: Rig) -> None:
    assert rig.certificate.report(NAME) is None


@pytest.mark.skipif(sys.platform == "win32", reason="the refusal is a chmod, which Windows ignores")
def test_a_store_that_refuses_is_a_failed_renewal_not_a_refusal(rig: Rig) -> None:
    rig.certificate.obtain(NAME)
    rig.now += 70 * DAY_S
    kept = rig.store.serving(NAME, staging=False)
    calls = len(rig.authority.log)
    rig.store.root.chmod(0o755)
    assert rig.certificate.renew_if_due(NAME) == "failed"
    rig.store.root.chmod(0o700)
    assert len(rig.authority.log) == calls
    assert rig.store.serving(NAME, staging=False) == kept


@pytest.mark.skipif(
    sys.platform == "win32", reason="the product refuses private restart permissions off POSIX"
)
def test_running_renewal_command_sends_daily_expiry_notices_and_stops_after_recovery(
    rig, tmp_path, capsys, monkeypatch
):
    from dreamference.audit.egress_audit import EgressAudit
    from dreamference.remote.remote_public_web_admin import PublicWebAdmin
    from dreamference.remote.remote_public_web_settings import PublicWebSettings

    delivered = []

    class Notice:
        def send(self, message):
            delivered.append(message)
            return True

    class Timer:
        installs = 0

        @classmethod
        def install(cls):
            cls.installs += 1
            return True

        @staticmethod
        def state():
            return "active"

    settings = PublicWebSettings(tmp_path / "web-public.toml")
    monkeypatch.setattr(
        "dreamference.remote.remote_public_web_settings.PublicWebSettings", lambda: settings
    )
    admin = PublicWebAdmin(rig.certificate, settings, Notice(), Timer)
    assert EgressAudit._public_web_exceptions() == []
    assert admin.schedule() == 1 and Timer.installs == 0
    assert admin.renew() == 0 and not rig.authority.log
    rig.certificate.obtain(NAME, staging=True)
    settings.write(NAME, staging=True)
    assert "staging" in EgressAudit._public_web_exceptions()[0]
    assert admin.schedule() == 0 and Timer.installs == 1
    rig.now += 91 * DAY_S
    rig.authority.knobs.fail_new_order = True
    assert admin.renew() == 1
    assert len(delivered) == 1
    capsys.readouterr()
    assert admin.status() == 0
    assert capsys.readouterr().out.startswith("EXPIRED")
    assert admin.renew() == 1 and len(delivered) == 1
    rig.now += DAY_S
    assert admin.renew() == 1 and len(delivered) == 2
    rig.authority.knobs.fail_new_order = False
    assert admin.renew() == 0 and len(delivered) == 2
    assert admin.renew() == 0 and len(delivered) == 2


def test_a_malformed_http_reply_is_an_authority_failure_not_a_crash(monkeypatch):
    import http.client
    import urllib.request

    class Opener:
        def open(self, request, timeout=None):
            raise http.client.BadStatusLine("garbage")

    monkeypatch.setattr(urllib.request, "build_opener", lambda *handlers: Opener())
    with pytest.raises(AcmeError, match="could not be reached"):
        UrllibTransport().request("GET", "https://ca.test/directory", None, {})


# -- the CAA records (#7188) ------------------------------------------------------------------


def test_a_renewal_is_refused_while_the_caa_records_are_missing(rig: Rig) -> None:
    rig.certificate.obtain(NAME)
    kept = rig.store.serving(NAME, staging=False)
    rig.now += 70 * DAY_S
    asked = orders(rig)
    rig.caa = [[]]
    assert rig.certificate.renew_if_due(NAME) == "failed"
    assert orders(rig) == asked
    assert rig.store.serving(NAME, staging=False) == kept


def test_every_run_looks_at_the_caa_records_and_status_warns_at_once(rig: Rig) -> None:
    rig.certificate.obtain(NAME)
    rig.caa = [[]]
    assert rig.certificate.renew_if_due(NAME) == "kept"
    report = rig.certificate.report(NAME)
    assert report is not None
    said = "\n".join(report.lines)
    assert f"accounturi={BASE}/acct/1" in said and 'issuewild ";"' in said
    assert "stays on" in said


@pytest.mark.parametrize(
    ("change", "said"),
    [
        (lambda right: [], "does not have the two CAA records yet"),
        (lambda right: right[:1], "has other CAA records"),
        (lambda right: right[1:], "has other CAA records"),
        (lambda right: wanted(f"{BASE}/acct/2"), "has other CAA records"),
        (lambda right: [*right, CaaRecord(0, "issue", "ca.example")], "has other CAA records"),
        (lambda right: [CaaRecord(0, "issue", "letsencrypt.org"), right[1]], "has other CAA"),
        (lambda right: [CaaRecord(0, "CNAME", "")], "is an alias (CNAME)"),
    ],
)
def test_one_name_server_with_other_records_refuses_the_order(rig: Rig, change, said) -> None:
    right = wanted(f"{BASE}/acct/1")
    rig.caa = [right, change(right)]
    with pytest.raises(PublicRouteError, match=re.escape(said)) as refused:
        rig.certificate.obtain(NAME)
    assert f'{NAME}. CAA 0 issuewild ";"' in str(refused.value)
    assert orders(rig) == 0 and rig.store.serving(NAME, staging=False) is None


def test_spaces_and_the_order_of_parameters_do_not_matter(rig: Rig) -> None:
    value = f"LetsEncrypt.org ;accounturi = {BASE}/acct/1;  validationmethods=http-01 "
    rig.caa = [[CaaRecord(0, "issuewild", ";"), CaaRecord(0, "issue", value)]]
    assert rig.certificate.obtain(NAME)


def test_the_caa_notice_goes_out_at_once_then_daily_and_ends_with_the_repair(rig: Rig) -> None:
    rig.certificate.obtain(NAME)
    rig.caa = [[]]
    rig.certificate.renew_if_due(NAME)
    notice = rig.certificate.report(NAME).caa_notice
    assert notice and "stays on" in notice and len(notice) < TEXT_LIMIT
    rig.certificate.notice_sent(NAME, caa=True)
    rig.certificate.renew_if_due(NAME)
    assert rig.certificate.report(NAME).caa_notice is None
    rig.now += DAY_S
    assert rig.certificate.report(NAME).caa_notice == notice
    rig.caa = [wanted(f"{BASE}/acct/1")]
    assert rig.certificate.renew_if_due(NAME) == "kept"
    report = rig.certificate.report(NAME)
    assert report.caa_notice is None and "CAA" not in "".join(report.lines)


def test_records_that_cannot_be_read_refuse_a_renewal_but_are_not_called_missing(rig: Rig) -> None:
    rig.certificate.obtain(NAME)

    def unreadable(name):
        raise PublicRouteError("no name server answered")

    rig.certificate.read_caa = unreadable
    assert rig.certificate.renew_if_due(NAME) == "kept"
    report = rig.certificate.report(NAME)
    assert "missing" not in report.caa_notice
    assert "could not be checked (no name server answered)" in "".join(report.lines)
    rig.now += 70 * DAY_S
    assert rig.certificate.renew_if_due(NAME) == "failed"


def test_an_unanswered_caa_check_raises_the_notice_once_a_day(rig: Rig) -> None:
    rig.certificate.obtain(NAME)
    right = rig.certificate.read_caa

    def unreadable(name):
        raise PublicRouteError("no name server answered")

    rig.certificate.read_caa = unreadable
    assert rig.certificate.renew_if_due(NAME) == "kept"
    notice = rig.certificate.report(NAME).caa_notice
    assert notice and "could not be checked" in notice and "missing" not in notice
    rig.certificate.notice_sent(NAME, caa=True)
    rig.certificate.renew_if_due(NAME)
    assert rig.certificate.report(NAME).caa_notice is None
    # Records found to be wrong are other news: said at once, not a day later.
    rig.certificate.read_caa, rig.caa = right, [[]]
    rig.certificate.renew_if_due(NAME)
    assert "missing or different" in rig.certificate.report(NAME).caa_notice


def test_only_a_good_caa_check_moves_the_kept_time(rig: Rig) -> None:
    def kept() -> object:
        return PublicWebStore(rig.store.root).state(NAME, staging=False)["caa_ok"]

    rig.certificate.obtain(NAME)
    issued = int(rig.now)
    assert kept() == issued
    rig.now += DAY_S
    rig.caa = [[]]
    rig.certificate.renew_if_due(NAME)
    assert kept() == issued

    def unreadable(name):
        raise PublicRouteError("no name server answered")

    right, rig.certificate.read_caa = rig.certificate.read_caa, unreadable
    rig.certificate.renew_if_due(NAME)
    assert kept() == issued
    rig.certificate.read_caa, rig.caa = right, [wanted(f"{BASE}/acct/1")]
    rig.now += DAY_S
    rig.certificate.renew_if_due(NAME)
    assert kept() == int(rig.now)


def test_airgapped_asks_no_name_server(rig: Rig) -> None:
    rig.certificate.obtain(NAME)
    asked: list[str] = []
    rig.certificate.read_caa = asked.append
    rig.airgap = "on"
    assert rig.certificate.renew_if_due(NAME) == "kept" and asked == []


def test_the_timers_run_sends_the_caa_notice_once_a_day(rig: Rig) -> None:
    from dreamference.remote.remote_public_web_admin import PublicWebAdmin

    sent: list[str] = []

    class Notice:
        def send(self, text):
            sent.append(text)
            return True

    class Settings:
        def read(self):
            return NAME, False

        def recorded_on(self):
            return False

    rig.certificate.obtain(NAME)
    rig.caa = [[]]
    admin = PublicWebAdmin(rig.certificate, Settings(), Notice())
    assert (admin.renew(), admin.renew()) == (0, 0)
    assert len(sent) == 1 and "CAA" in sent[0]


def test_status_looks_at_the_caa_records_itself(rig: Rig, capsys) -> None:
    from types import SimpleNamespace

    from dreamference.remote.remote_public_web_admin import PublicWebAdmin

    sent: list[str] = []
    settings = SimpleNamespace(read=lambda: (NAME, False), recorded_on=lambda: False)
    notice = SimpleNamespace(send=lambda text: sent.append(text) is None)
    admin = PublicWebAdmin(rig.certificate, settings, notice)
    rig.certificate.obtain(NAME)
    assert admin.status() == 0
    assert "CAA" not in capsys.readouterr().out and sent == []
    rig.caa = [[]]
    assert (admin.status(), admin.status()) == (0, 0)
    assert capsys.readouterr().out.count("does not have the two CAA records yet") == 2
    assert len(sent) == 1 and "missing or different" in sent[0]


@pytest.mark.parametrize(
    ("issue", "wild"),
    [
        ("\xa0{}", ";"),  # not a space of the CAA syntax
        ("{}\n", ";"),
        ("{};", ";"),  # a parameter is announced and missing
        ("{}", ";;"),
        ("{}", "; ;"),
    ],
)
def test_a_malformed_caa_value_is_not_the_right_one(rig: Rig, issue: str, wild: str) -> None:
    right = wanted(f"{BASE}/acct/1")[0].value
    rig.caa = [[CaaRecord(0, "issue", issue.format(right)), CaaRecord(0, "issuewild", wild)]]
    with pytest.raises(PublicRouteError, match="has other CAA records"):
        rig.certificate.obtain(NAME)
    assert orders(rig) == 0


@pytest.mark.parametrize("answer", UNSOUND.values(), ids=UNSOUND.keys())
def test_an_unsound_answer_does_not_move_the_good_time(rig: Rig, answer) -> None:
    rig.name, rig.caa = HOST, [wanted(f"{BASE}/acct/1")]
    rig.certificate.obtain(HOST)
    good = int(rig.now)
    rig.now += DAY_S
    with serving(answer) as dns:
        rig.certificate.read_caa = dns.caa
        assert rig.certificate.renew_if_due(HOST) == "kept"
    record = rig.store.state(HOST, staging=False) or {}
    assert record["caa_ok"] == good and "cannot be read" in record["caa_unread"]


@pytest.mark.parametrize("policy", [True, False])
def test_the_caa_records_are_what_stops_the_boxs_own_account(rig, tmp_path, policy) -> None:
    """T-4: the authority reads the node's zone; the box answers for the name on port 80."""
    rig.name = HOST
    records = [caa(record) for record in wanted(f"{BASE}/acct/1")] if policy else []
    with serving(zone(records, servers=1)) as dns:
        rig.certificate.read_caa = dns.caa
        rig.authority.caa = lambda name: dns.caa(name)[0]
        if policy:
            assert rig.certificate.obtain(HOST)
        else:
            with pytest.raises(PublicRouteError, match="does not have the two CAA records"):
                rig.certificate.obtain(HOST)
        box = PublicWebStore(tmp_path / "box")
        box.prepare(HOST, staging=False)
        rig.authority.fetch = lambda name, token: (box.challenge_folder() / token).read_text()
        client = AcmeClient(
            DIRECTORY,
            rig.authority,
            load_account_key(box, staging=False),
            rig.slept.append,
            lambda: rig.now,
        )
        assert client.register() == f"{BASE}/acct/2"
        issued = len(rig.authority.issued)
        if policy:
            with pytest.raises(AcmeError, match="caa"):
                client.obtain(HOST, box)
            assert len(rig.authority.issued) == issued == 1
        else:
            assert client.obtain(HOST, box)
            assert len(rig.authority.issued) == 1


def test_a_renewal_uses_the_answer_it_checked(rig: Rig) -> None:
    rig.certificate.obtain(NAME)
    rig.now += 70 * DAY_S
    answers = [rig.caa]

    def once(name: str) -> list[list[CaaRecord]]:
        if not answers:
            raise PublicRouteError("no name server answered")
        return answers.pop()

    rig.certificate.read_caa = once
    assert rig.certificate.renew_if_due(NAME) == "renewed"


def test_a_checked_client_is_still_refused_when_airgapped(rig: Rig) -> None:
    client = rig.certificate.check_caa(NAME)
    rig.certificate.airgapped = lambda: "on"
    with pytest.raises(PublicRouteError, match="airgapped is on"):
        rig.certificate.obtain(NAME, client=client)
    assert orders(rig) == 0


@pytest.mark.parametrize("error", [KeyboardInterrupt, RuntimeError])
def test_an_interrupted_check_does_not_move_the_good_time(rig: Rig, error) -> None:
    rig.certificate.obtain(NAME)
    good = int(rig.now)
    rig.now += DAY_S

    def interrupted(name: str) -> None:
        raise error

    rig.certificate.read_caa = interrupted
    with pytest.raises(error):
        rig.certificate.check_caa(NAME)
    assert (rig.store.state(NAME, staging=False) or {})["caa_ok"] == good


def test_a_check_beside_a_sent_notice_keeps_both(rig: Rig, monkeypatch) -> None:
    rig.certificate.obtain(NAME)
    rig.caa = [[]]
    status = threading.Thread(target=rig.certificate.look_at_caa, args=(NAME,))
    read = rig.store.state

    def state(name: str, *, staging: bool) -> dict | None:
        """The other command runs just after the first one has read the record."""
        record = read(name, staging=staging)
        if threading.current_thread() is not status and status.ident is None:
            status.start()
            status.join(0.5)
        return record

    monkeypatch.setattr(rig.store, "state", state)
    rig.certificate.notice_sent(NAME)
    status.join()
    record = read(NAME, staging=False) or {}
    assert record["last_notice"] == int(rig.now) and record["caa_fault"]


def test_a_fault_found_while_a_renewal_runs_is_kept(rig: Rig) -> None:
    rig.certificate.obtain(NAME)
    rig.now += 70 * DAY_S
    fetch = rig.authority.fetch

    def beside(name: str, token: str) -> str | None:
        rig.caa = [[]]
        rig.certificate.look_at_caa(NAME)
        return fetch(name, token)

    rig.authority.fetch = beside
    assert rig.certificate.renew_if_due(NAME) == "renewed"
    report = rig.certificate.report(NAME)
    assert report is not None and report.caa_notice
    assert "does not have the two CAA records yet" in "\n".join(report.lines)


@pytest.mark.xfail(strict=True, reason="bug #7188: the first state is written over a status")
def test_a_fault_found_right_after_the_first_installation_is_kept(rig: Rig, monkeypatch) -> None:
    def look() -> None:
        rig.certificate.look_at_caa(NAME)
        rig.certificate.notice_sent(NAME, caa=True)

    status = threading.Thread(target=look)
    put = rig.store.install

    def install(name: str, key_pem: bytes, chain_pem: bytes, *, staging: bool) -> None:
        """A status command sees the first certificate before its state is written."""
        put(name, key_pem, chain_pem, staging=staging)
        rig.caa = [[]]
        status.start()
        status.join(0.5)

    monkeypatch.setattr(rig.store, "install", install)
    rig.certificate.obtain(NAME)
    status.join()
    record = rig.store.state(NAME, staging=False) or {}
    assert record["caa_fault"] and record["caa_notice"] == int(rig.now)
    assert record["not_after"] and record["issued_at"] == int(rig.now)


@pytest.mark.xfail(strict=True, reason="bug #7188: the installation's time is kept as the look's")
def test_the_first_state_keeps_the_time_of_the_good_look(rig: Rig) -> None:
    looked = int(rig.now)
    fetch = rig.authority.fetch

    def slow(name: str, token: str) -> str | None:
        rig.now += 600
        return fetch(name, token)

    rig.authority.fetch = slow
    rig.certificate.obtain(NAME)
    record = rig.store.state(NAME, staging=False) or {}
    assert record["caa_ok"] == looked and record["issued_at"] == int(rig.now) > looked
