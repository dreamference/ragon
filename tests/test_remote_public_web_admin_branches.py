"""PublicWebAdmin's off, no-certificate and notice-failure branches, on fake collaborators."""

from types import SimpleNamespace

from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_admin import PublicWebAdmin

NAME = "node.example.test"


class Settings:
    def __init__(self, value=("x", False), error=None):
        self.value, self.error = value, error

    def read(self):
        if self.error:
            raise self.error
        return self.value

    def recorded_on(self):
        return (
            False  # nothing for `/airgapped on` to close: test_remote_public_web_switch.py has that
        )


class Certificate:
    def __init__(self, report=None, outcome="kept", sent_error=None):
        self._report, self.outcome, self.sent_error = report, outcome, sent_error
        self.calls = []

    def report(self, name, *, staging=False):
        self.calls.append(("report", name, staging))
        return self._report

    def look_at_caa(self, name, *, staging=False):
        self.calls.append(("caa", name, staging))

    def renew_if_due(self, name, *, staging=False):
        self.calls.append(("renew", name, staging))
        return self.outcome

    def notice_sent(self, name, *, staging=False, caa=False):
        self.calls.append(("sent", name, staging))
        if self.sent_error:
            raise self.sent_error


class Notice:
    def __init__(self, stored=True):
        self.stored, self.sent = stored, []

    def send(self, message):
        self.sent.append(message)
        return self.stored


class Timer:
    installs = 0

    @classmethod
    def install(cls):
        cls.installs += 1
        return False

    @staticmethod
    def state():
        return "inactive"


def _admin(certificate=None, settings=None, notice=None):
    return PublicWebAdmin(
        certificate or Certificate(), settings or Settings((NAME, False)), notice or Notice(), Timer
    )


def test_status_with_the_page_off_says_so_and_asks_for_nothing_else(capsys):
    certificate = Certificate()
    assert _admin(certificate, Settings(None)).status() == 0
    assert "The public page is off." in capsys.readouterr().out
    assert certificate.calls == []


def test_an_unusable_settings_file_is_reported_as_off_with_its_reason(capsys):
    admin = _admin(settings=Settings(error=PublicRouteError("file is writable by others")))
    assert admin.status() == 0
    out = capsys.readouterr().out
    assert "The public page is off: file is writable by others" in out
    assert admin.schedule() == 1


def test_status_without_a_certificate_names_the_name_authority_and_timer(capsys):
    admin = _admin(settings=Settings((NAME, True)))
    assert admin.status() == 0
    out = capsys.readouterr().out
    assert f"no certificate is kept for {NAME}" in out
    assert f"public page: on, name {NAME}, authority staging" in out
    assert "renewal timer: inactive" in out


def test_status_says_production_when_not_staging(capsys):
    _admin().status()
    assert "authority production" in capsys.readouterr().out


def test_a_timer_that_cannot_be_installed_fails_the_schedule_command():
    assert _admin().schedule() == 1 and Timer.installs >= 1


def test_renew_with_the_page_off_touches_nothing():
    certificate = Certificate()
    assert _admin(certificate, Settings(None)).renew() == 0
    assert certificate.calls == []


def test_a_failed_renewal_exits_nonzero_even_when_no_notice_is_due(capsys):
    certificate = Certificate(outcome="failed")
    assert _admin(certificate).renew() == 1
    assert f"renewal for {NAME}: failed" in capsys.readouterr().out


def test_a_notice_the_outbox_refuses_fails_the_run_and_is_not_recorded(capsys):
    certificate = Certificate(report=SimpleNamespace(notice="expired", caa_notice=None))
    notice = Notice(stored=False)
    assert _admin(certificate, notice=notice).renew() == 1
    assert notice.sent == ["expired"]
    assert not any(call[0] == "sent" for call in certificate.calls)
    assert "could not be stored" in capsys.readouterr().out


def test_a_notice_that_cannot_be_recorded_fails_the_run_and_warns_of_a_repeat(capsys):
    certificate = Certificate(
        report=SimpleNamespace(notice="expired", caa_notice=None), sent_error=OSError("disk")
    )
    assert _admin(certificate).renew() == 1
    assert "may repeat" in capsys.readouterr().out


def test_a_stored_and_recorded_notice_is_a_clean_run():
    certificate = Certificate(report=SimpleNamespace(notice="expired", caa_notice=None))
    assert _admin(certificate).renew() == 0
    assert ("sent", NAME, False) in certificate.calls
