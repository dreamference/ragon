"""PW14: the docs carry the risk text word for word, name only real commands, and claim nothing for 0.9.10."""

import re
from pathlib import Path

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.remote.remote_public_web_first_notice import (
    CERTIFICATE_RISK,
    RISK_PARAGRAPH,
    PublicWebFirstNotice,
)

ROOT = Path(__file__).resolve().parent.parent
PAGE = ROOT / "docs" / "nodes" / "public-page.md"
DEV = ROOT / "docs" / "dev" / "public-web.md"
FAQ = ROOT / "docs" / "community" / "faq.md"
SPEC = ROOT / "specs" / "DREAMFERENCE_RAGON_PUBLIC_WEB.md"


def _flat(path: Path) -> str:
    return " ".join(path.read_text(encoding="utf-8").split())


def test_the_user_page_carries_the_risk_paragraph_word_for_word() -> None:
    assert RISK_PARAGRAPH in SPEC.read_text(encoding="utf-8")
    assert RISK_PARAGRAPH in _flat(PAGE)


def test_the_user_page_and_the_notice_carry_the_certificate_risk() -> None:
    assert CERTIFICATE_RISK in _flat(PAGE)
    assert CERTIFICATE_RISK in PublicWebFirstNotice.text("n", staging=False)


def test_the_user_page_lists_what_is_exposed() -> None:
    text = _flat(PAGE)
    for part in (
        "the sign-in page",
        "the node's chat and work threads",
        "the admin pages and Full Access",
    ):
        assert part in text
        assert part in PublicWebFirstNotice.text("n", staging=False)


def test_the_docs_claim_nothing_for_0_9_10() -> None:
    for path in (PAGE, DEV, FAQ):
        assert path.exists()
    assert "not in 0.9.10" in _flat(PAGE)
    assert "not in 0.9.10" in _flat(FAQ)
    assert "0.9.11" in _flat(DEV)


def test_every_public_command_in_the_docs_is_in_the_help() -> None:
    top = DreamferenceCLIController.build_parser()
    web = next(
        a for a in top._actions if hasattr(a, "choices") and a.choices and "web" in a.choices
    ).choices["web"]
    pub = next(
        a for a in web._actions if hasattr(a, "choices") and a.choices and "public" in a.choices
    ).choices["public"]
    subs = next(a for a in pub._actions if hasattr(a, "choices") and a.choices).choices
    named = set(re.findall(r"ragon-admin web public ([a-z]+)", PAGE.read_text(encoding="utf-8")))
    assert named == {"enable", "status", "renew", "disable"}
    assert named <= set(subs)


def test_no_address_or_host_in_the_docs() -> None:
    for path in (PAGE, DEV):
        text = path.read_text(encoding="utf-8")
        assert not re.search(r"\b\d{1,3}(\.\d{1,3}){3}\b", text)
        assert "/home/" not in text


def test_the_page_uses_a_quoted_variable_and_names_the_prerequisites() -> None:
    raw = PAGE.read_text(encoding="utf-8")
    assert "<the name>" not in raw
    assert 'ragon-admin web public enable --name "$name"' in raw
    text = _flat(PAGE)
    for part in (
        "relay box's half of the page is set up",
        "relay box",
        "at least 12 characters",
        "`/airgapped` is off",
    ):
        assert part in text


def test_the_page_tells_first_enable_from_re_enable_and_forget_correctly() -> None:
    text = _flat(PAGE)
    assert "does not ask again" in text
    assert "does not remove the acceptance" in text
    assert "~/.config/dreamference/web-public-accepted" in text
    assert "also forgets the acceptance" not in text


def test_the_dev_note_states_the_digest_rule() -> None:
    text = _flat(DEV)
    assert "one hash over both texts" in text
    assert "either one" in text


def test_the_page_asks_for_a_fully_qualified_name_and_the_start_step() -> None:
    raw = PAGE.read_text(encoding="utf-8")
    assert 'name="the-name-you-chose"' not in raw
    match = re.search(r'^name="([^"]+)"', raw, re.MULTILINE)
    assert match is not None and "." in match.group(1)
    text = _flat(PAGE)
    assert "fully qualified public DNS name" in text
    assert raw.index("ragon-admin web public enable") < raw.index("ragon web start")
    assert "does not start the listener" in text
