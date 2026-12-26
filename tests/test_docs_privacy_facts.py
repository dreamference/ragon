"""Check what the FAQ and the pages around it say about the limits of the air gap."""

import asyncio
import json
import re
from pathlib import Path

import pytest

from dreamference.node.node_settings import NodeSettings
from dreamference.vllm_server.model_gate_auth import AUTH_FILE, ModelGateAuth

DOCS = Path(__file__).resolve().parent.parent / "docs"


def _text(page: str) -> str:
    return (DOCS / page).read_text(encoding="utf-8")


ROOT = DOCS.parent
NOT_COVERED = "reference/privacy/#air-gapped-sessions"


def test_no_public_text_says_the_air_gap_turns_all_of_it_off():
    """The air gap has limits the privacy page names; no FAQ may deny them (tracker #3267)."""
    english = [DOCS / "community/faq.md", ROOT / "README.md", ROOT / "website/index.html"]
    english += [ROOT / "website/en/index.html", ROOT / "website/old/index.html"]
    english += [ROOT / "website/old/en/index.html"]
    english += [ROOT / "website/i18n/en.json", ROOT / "website/i18n/next/faq/en.json"]
    claim = re.compile(r"all of it is off|turns all of it off", re.IGNORECASE)
    assert not [str(path) for path in english if claim.search(path.read_text(encoding="utf-8"))]


def test_every_faq_answer_on_the_air_gap_links_what_it_does_not_cover():
    faq = _text("community/faq.md")
    answer = faq.partition("### Does anything ever reach the internet?")[2].partition("\n###")[0]
    assert "../reference/privacy.md#air-gapped-sessions" in answer
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    answer = readme.partition("Does anything ever go out to the internet?")[2]
    assert NOT_COVERED in answer.partition("</details>")[0]
    website = ROOT / "website"
    codes = [
        entry["code"] for entry in json.loads((website / "src/languages.json").read_text("utf-8"))
    ]
    for code in codes:
        for path, key in (
            (website / "i18n/next/faq" / f"{code}.json", "faq.a4"),
            (website / "i18n" / f"{code}.json", "faq.p11"),
        ):
            assert NOT_COVERED in json.loads(path.read_text(encoding="utf-8"))[key], (code, key)
        for page in (website / code / "index.html", website / "old" / code / "index.html"):
            assert NOT_COVERED in page.read_text(encoding="utf-8"), page
    assert NOT_COVERED in (website / "index.html").read_text(encoding="utf-8")


def test_the_air_gap_command_stands_whole_in_every_language():
    """No translation may glue its words to the command's tag (tracker #3267)."""
    website = ROOT / "website"
    glued = re.compile(r"[A-Za-z]<code>/airgapped|/airgapped on</code>[A-Za-z]")
    for entry in json.loads((website / "src/languages.json").read_text("utf-8")):
        code = entry["code"]
        texts = {
            f"{path.parent.name}/{path.name} {key}": json.loads(path.read_text("utf-8"))[key]
            for path, key in (
                (website / "i18n/next/faq" / f"{code}.json", "faq.a4"),
                (website / "i18n" / f"{code}.json", "faq.p11"),
            )
        }
        for page in (website / code / "index.html", website / "old" / code / "index.html"):
            texts[str(page.relative_to(ROOT))] = page.read_text(encoding="utf-8")
        for name, text in texts.items():
            assert "<code>/airgapped on</code>" in text, name
            assert not glued.search(text), name


def _paragraph(page: str, holds: str) -> str:
    """The one paragraph or list item of a docs page that holds a phrase, on one line."""
    blocks = [" ".join(block.split()) for block in re.split(r"\n\s*\n|\n(?=- )", _text(page))]
    found = [block for block in blocks if holds in block]
    assert len(found) == 1, (page, holds, found)
    return found[0]


def test_the_thread_promise_names_the_administrators_watch_beside_it():
    """An administrator may watch another account's linked host (tracker #3856)."""
    paragraph = _paragraph("reference/privacy.md", "never see each other's threads")
    for words in ("exception", "administrator may watch", "read-only", "audit log"):
        assert words in paragraph, words


def test_network_exposure_says_what_is_not_encrypted_on_the_local_network():
    """The same passage that speaks of other machines says what they can read (tracker #3854)."""
    paragraph = _paragraph("reference/privacy.md", "**Network exposure.**")
    assert "Not everything on your local network is encrypted" in paragraph
    assert "`http://`" in paragraph and "encrypted end to end" in paragraph
    assert "it reads nothing of yours" not in paragraph
    assert "account that `ragon web` serves" in paragraph
    connect = _paragraph("nodes/connect.md", "**Anyone on your network can then use")
    assert "nothing is encrypted" not in connect
    assert "not everything is encrypted" in connect


SERVED_ONLY = "with the username and password of the"
# Who reaches what, per page: the paragraph that says it (found by a phrase), and its words. The code
# that decides each row: the web page NodeSettings.web_bind_address and server.rs verify_served; search
# NodeSettings.search_bind_address (no sign-in); the model ModelGateAuth.check and `[node]
# auth_enforce` (Linux only: a Mac or Windows node has no gate), whether or not the node is advertised.
ACCESS = {
    "privacy: the web page, shared, serves one account": (
        "reference/privacy.md",
        "**Network exposure.**",
        ("serves this machine only", "on an advertised node", "another account is refused"),
    ),
    "privacy: search is shared once the node is advertised": (
        "reference/privacy.md",
        "**Network exposure.**",
        (
            "Web search is published on `127.0.0.1` only until you advertise the node",
            "anyone on your network can search through it, with no sign-in",
            "The other sidecars (Google, images, voice) stay on `127.0.0.1`",
        ),
    ),
    "privacy: the model by default": (
        "reference/privacy.md",
        "**Network exposure.**",
        (
            "advertised or not",
            "By default it asks for no sign-in and no API key",
            "Another machine on your network can therefore send it prompts",
        ),
    ),
    "privacy: the model with sign-in enforced": (
        "reference/privacy.md",
        "**Network exposure.**",
        (
            "`auth_enforce = true` under `[node]`",
            "a prompt without a Ragon sign-in or API key is refused",
            "A Mac or Windows node has no such check",
        ),
    ),
    "connect: search": (
        "nodes/connect.md",
        "**Anyone on your network can then use",
        ("can then use web search through the node**, with no sign-in",),
    ),
    "connect: the model, by default and enforced": (
        "nodes/connect.md",
        "**Anyone on your network can then use",
        (
            "By default they can also send prompts to its model, even without this command",
            "a Linux node can require a sign-in for that",
        ),
    ),
    "connect: the web page serves one account": (
        "nodes/connect.md",
        "**Anyone on your network can then use",
        (f"{SERVED_ONLY} account the web UI serves", "another account is refused"),
    ),
    "web: signing in": (
        "apps/web.md",
        "Every browser signs in",
        (f"{SERVED_ONLY} Ragon account that this `ragon web` serves", "another account is refused"),
    ),
    "web: from a phone": (
        "apps/web.md",
        "open the node's address in the other device's browser",
        ("Only the account that this `ragon web` serves gets in", "another account is refused"),
    ),
    "accounts: a prompt without a sign-in": (
        "nodes/accounts.md",
        "keeps the accounts; every other node",
        ("with no sign-in is still answered", "unless the node requires one"),
    ),
    "accounts: the web page serves one account": (
        "nodes/accounts.md",
        "The web page signs in",
        ("the account that this `ragon web` serves", "another account is refused"),
    ),
    "monitoring: the web page serves one account": (
        "nodes/monitoring.md",
        "**In a browser**",
        ("signed in with the account that `ragon web` serves",),
    ),
    "sidecars: search is shared once the node is advertised": (
        "nodes/sidecars.md",
        "Every sidecar listens on loopback only",
        ("with one exception", "advertised", "publishes web search to your local network"),
    ),
}
# What no page may say, because a row above says otherwise.
NEVER = {
    "any account opens the web page": r"(?:sign(?:s|ed)? in with|password of) (?:a|your|any) Ragon account",
    "search stays on this machine": r"sidecars \([^)]*search[^)]*\) are published on `127",
    "every node asks before it answers": r"Every Ragon node asks you to sign in before it answers",
    "the model never asks": r"at port 8000, with no API key",
    "everyone uses the model": r"can then use the model",
    "a link signs the browser in": r"sign this machine's browser in|a link that works once",
    "nothing is encrypted": r"nothing is encrypted on",
}


@pytest.mark.parametrize("fact", ACCESS)
def test_each_page_says_who_reaches_what(fact: str):
    """Shared search, the model by default and enforced, the served account (#3854, #3918)."""
    page, holds, words = ACCESS[fact]
    paragraph = _paragraph(page, holds)
    assert not [part for part in words if part not in paragraph], paragraph


@pytest.mark.parametrize("claim", NEVER)
def test_no_page_contradicts_who_reaches_what(claim: str):
    pages = [page for page in DOCS.rglob("*.md") if not {"dev", "releases"} & set(page.parts)]
    assert len(pages) > 40
    said = {str(page): " ".join(page.read_text(encoding="utf-8").split()) for page in pages}
    assert not [page for page, text in said.items() if re.search(NEVER[claim], text)]


def test_the_setting_the_privacy_page_names_makes_the_gate_refuse(tmp_path, monkeypatch):
    """The page's own words, written to the page's own file, refuse a prompt with no sign-in."""
    paragraph = _paragraph("reference/privacy.md", "**Network exposure.**")
    named = re.search(r"`(\w+ = true)` under `(\[\w+\])` in `~/([^`]+)`", paragraph)
    assert named, paragraph
    monkeypatch.setenv("HOME", str(tmp_path))
    path = ["POST", "/v1/responses", []]
    gate = ModelGateAuth(str(tmp_path), ("127.0.0.1", 1))

    def verdict() -> str:
        written = json.dumps({"enforce": NodeSettings.auth_enforce()})
        (tmp_path / AUTH_FILE).write_text(written, encoding="utf-8")
        return asyncio.run(gate.check(b"POST /v1/responses HTTP/1.1\r\n", *path))["verdict"]

    assert verdict() == "serve"
    config = tmp_path / named[3]
    config.parent.mkdir(parents=True)
    config.write_text(f"{named[2]}\n{named[1]}\n", encoding="utf-8")
    assert verdict() == "refuse"


# In each language: this machine, the network of an enabled node, and the one account that gets in.
CARD = {
    "ar": ("على هذا الجهاز فقط", "من شبكتك", "بحساب Ragon الذي تخدمه واجهة الويب هذه"),
    "bn": ("শুধু এই মেশিনে", "আপনার নেটওয়ার্ক থেকেও", "এই ওয়েব UI যে Ragon অ্যাকাউন্টের জন্য চলে"),
    "de": ("nur auf diesem Rechner", "aus Ihrem Netzwerk", "mit dem Ragon-Konto, für das diese"),
    "en": ("on this machine only", "from your network", "the Ragon account this web UI serves"),
    "es": ("solo en este equipo", "desde tu red", "la cuenta de Ragon a la que sirve esta"),
    "fr": ("sur cette machine uniquement", "depuis votre réseau", "le compte Ragon que sert cette"),
    "ha": ("a wannan na'ura kaɗai", "daga cibiyar sadarwarka", "asusun Ragon da wannan shafin"),
    "hi": ("केवल इसी मशीन पर", "आपके नेटवर्क से भी", "उस Ragon खाते से जिसके लिए यह वेब UI"),
    "id": ("hanya di mesin ini", "dari jaringan Anda", "akun Ragon yang dilayani UI web ini"),
    "ja": ("このマシン上のみ", "ネットワーク内からも", "この Web UI が対象とする Ragon アカウント"),
    "mr": ("फक्त याच मशीनवर", "तुमच्या नेटवर्कमधूनही", "हे वेब UI ज्या Ragon खात्यासाठी चालते"),
    "pcm": (
        "for dis machine only",
        "from your network",
        "di Ragon account wey dis web UI dey serve",
    ),
    "pt": ("somente nesta máquina", "pela sua rede", "a conta Ragon que esta interface web atende"),
    "ru": ("только на этой машине", "из вашей сети", "Ragon, которую обслуживает этот"),
    "sw": (
        "kwenye mashine hii tu",
        "kutoka mtandao wako",
        "akaunti ya Ragon inayohudumiwa na UI hii",
    ),
    "te": ("ఈ మెషీన్‌లో మాత్రమే", "మీ నెట్‌వర్క్ నుండి", "ఈ వెబ్ UI సేవలందించే Ragon ఖాతాతో"),
    "tr": (
        "yalnızca bu makinede",  # noqa: RUF001
        "ağınızdan da",  # noqa: RUF001
        "bu web arayüzünün hizmet verdiği Ragon hesabıyla",  # noqa: RUF001
    ),
    "ur": (
        "صرف اسی مشین پر",
        "آپ کے نیٹ ورک سے بھی",
        "اس Ragon اکاؤنٹ کے ساتھ جس کے لیے یہ ویب UI",
    ),
    "vi": ("chỉ trên máy này", "từ mạng của bạn", "tài khoản Ragon mà giao diện web này phục vụ"),
    "zh": ("仅限这台机器", "从您的网络访问", "此网页界面所服务的 Ragon 账户"),
}


def _left_out(card: str, code: str) -> list[str]:
    return [part for part in CARD[code] if part not in card]


@pytest.mark.parametrize(
    "card",
    [
        "Ragon Web UI on this machine only",
        "Ask and Work in a browser, on this machine only.",
        "Ask and Work in a browser: on this machine only, or, on a node you enable, also from your "
        "network with your Ragon account.",
        "Ask and Work in a browser: on this machine only, with the Ragon account this web UI serves.",
    ],
)
def test_a_card_without_the_network_or_the_served_account_is_refused(card: str):
    assert _left_out(card, "en")


def test_the_front_page_web_ui_card_names_the_other_devices_in_every_language():
    """An enabled node serves the web UI to other devices, for one account (tracker #3783)."""
    website = ROOT / "website"
    codes = [
        entry["code"] for entry in json.loads((website / "src/languages.json").read_text("utf-8"))
    ]
    assert sorted(codes) == sorted(CARD)
    wrong = {}
    for code in codes:
        words = json.loads((website / "i18n/next/top" / f"{code}.json").read_text("utf-8"))
        assert "Ragon" in words["top.d_web"], code
        wrong[code] = _left_out(words["top.d_web"], code)
        pages = [website / code / "index.html", website / code / "companies/index.html"]
        if code == "en":
            pages.append(website / "index.html")
        for page in pages:
            assert words["top.d_web"] in page.read_text(encoding="utf-8"), page
    assert not {code: parts for code, parts in wrong.items() if parts}
