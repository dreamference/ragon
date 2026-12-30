"""Check the privacy facts the docs must state, and the targets of the moved-anchor links."""

import asyncio
import json
import re
from pathlib import Path
from urllib.parse import urlsplit

import pytest
from test_model_gate import _quiet_start

from dreamference.hardware.model_matrix_registry import MODELS_RELEASE_URL
from dreamference.node.cluster_tls import NODE_FILE, TRUST_FILE, ClusterTls
from dreamference.node.node_settings import EVERY_INTERFACE, LOOPBACK, NodeSettings
from dreamference.remote.remote_settings import ACME_PRODUCTION, CLIENT_URL, CLOUDFLARE_API
from dreamference.vllm_server.model_gate_auth import AUTH_FILE, ModelGateAuth
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

DOCS = Path(__file__).resolve().parent.parent / "docs"


def _text(page: str) -> str:
    return (DOCS / page).read_text(encoding="utf-8")


def test_the_privacy_page_says_which_messengers_can_read_the_messages():
    row = next(
        line for line in _text("reference/privacy.md").splitlines() if "paired messenger" in line
    )
    assert "Telegram, Discord, KakaoTalk and WeChat can read your messages" in row
    assert "Signal's Note to Self is end-to-end encrypted" in row


def test_each_messenger_the_service_can_read_says_so_on_its_page():
    for name, service in (
        ("telegram", "Telegram"),
        ("discord", "Discord"),
        ("kakaotalk", "Kakao"),
        ("wechat", "Tencent"),
    ):
        assert f"{service} can read messages and answers" in _text(f"apps/messengers/{name}.md")


def test_the_privacy_page_warns_about_mail_and_repository_hooks():
    page = _text("reference/privacy.md")
    assert "mail as untrusted input" in page
    assert "`.git/hooks`" in page


def test_every_moved_anchor_points_at_a_heading_that_exists():
    targets = re.findall(
        r'"[\w.-]+":\s*"([\w/-]+)/#([\w-]+)"', _text("javascripts/moved-anchors.js")
    )
    assert targets
    missing = []
    for page, anchor in targets:
        path = DOCS / f"{page}.md"
        headings = (
            re.findall(r"^#+ (.+)$", path.read_text(encoding="utf-8"), re.M)
            if path.is_file()
            else []
        )
        anchors = set()
        for heading in headings:
            explicit = re.search(r"\{#([\w-]+)\}\s*$", heading)
            slug = re.sub(r"[^\w\s-]", "", heading.lower()).strip()
            anchors.add(explicit.group(1) if explicit else re.sub(r"[-\s]+", "-", slug))
        if anchor not in anchors:
            missing.append(f"{page}#{anchor}")
    assert not missing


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


def _section(page: str, heading: str) -> str:
    """One section of a docs page, from its heading to the next of that level, on one line."""
    found = re.findall(rf"(?ms)^## [^\n]*{re.escape(heading)}[^\n]*\n(.*?)(?=^## |\Z)", _text(page))
    assert len(found) == 1, (page, heading)
    return " ".join(found[0].split())


EXPOSURE = ("reference/privacy.md", "{#network-exposure}")
ENABLE = ("nodes/connect.md", "What `node enable` opens up")
SERVED = "opens only for the one account that this `ragon web` serves"
SIGN_IN = "username and password or, where the administrator has set it up, with [company sign-in]"
# Who reaches what, per page: its section, and the words that say it. The code that decides each row: the web page
# server.rs `verify_served` and enterprise.rs `home_session` (both sign-ins, one served account), its addresses
# NodeSettings.web_bind_address and cluster_door.py; search NodeSettings.search_bind_address; the model
# ModelGateAuth.check, `[node] auth_enforce` and VLLMServerManager._refuse_without_gate; a node of a cluster
# NodePrimaryOnly.on.
ACCESS = {
    "privacy: the web page serves one account": (*EXPOSURE, (SERVED, "Another account is refused")),
    "privacy: both ways to sign in to the web page": (*EXPOSURE, (SIGN_IN,)),
    "privacy: where the web page is reached": (
        *EXPOSURE,
        ("this machine only", "on a node that shares it", "node enable", "https://ragon.local"),
    ),
    "privacy: port 443 stays open": (
        *EXPOSURE,
        ("(port 443)", "neither `--no-web` nor `node disable` closes"),
    ),
    "privacy: search is shared once the node is advertised": (
        *EXPOSURE,
        (
            "**Web search** answers this machine only until you advertise the node",
            "anyone on your network can search through a DGX Spark or Linux node, with no sign-in",
            "Image search, voice input and the Google service stay on the machine",
            "the installer does that by itself unless you pass `--no-advertise`",
        ),
    ),
    "privacy: a node that waits for its first primary": (
        *EXPOSURE,
        (
            "**A DGX Spark or Linux node that waits for its first primary**",
            "advertised or not",
            "its web search answers only the node itself",
            "it serves no model and no web UI",
        ),
    ),
    "privacy: the networks of a Windows node": (
        *EXPOSURE,
        (
            "**A Windows node:**",
            "firewall rules",
            "its model and web UI only on networks set to Private or Domain in Windows, not on Public ones",
        ),
    ),
    "privacy: the model by default": (
        *EXPOSURE,
        (
            "By default it asks for no sign-in and no API key",
            "also when the node has accounts",
            "Another machine on your network can therefore send it prompts",
        ),
    ),
    "privacy: the model with sign-in required": (
        *EXPOSURE,
        (
            "`auth_enforce = true` under `[node]`",
            "a prompt without a Ragon sign-in or API key is refused",
            "if the part that checks sign-ins cannot start, the model server does not start either",
            "A Mac or Windows node has no such check",
        ),
    ),
    "privacy: a node of a cluster": (
        *EXPOSURE,
        (
            "**A node of a cluster is different:**",
            "its model answers only the node itself and the cluster's primary",
            "the web search of a DGX Spark or Linux node only the node itself",
            "A node that joined with an earlier version stays open until",
        ),
    ),
    "privacy: what is not encrypted": (
        *EXPOSURE,
        (
            "Not everything on your local network is encrypted",
            "`http://` address",
            "nor is web search through the node",
            "encrypted end to end",
        ),
    ),
    "connect: search": (
        *ENABLE,
        ("**anyone on your network can then use web search through the node**, with no sign-in",),
    ),
    "connect: the model, by default and with sign-in required": (
        *ENABLE,
        (
            "By default they can also send prompts to its model, even without this command",
            "also when the node has accounts",
            "a DGX Spark or Linux node can require a sign-in for that",
        ),
    ),
    "connect: the web page serves one account": (*ENABLE, (SERVED, "another account is refused")),
    "connect: both ways to sign in to the web page": (*ENABLE, (SIGN_IN,)),
    "connect: a node of a cluster": (
        *ENABLE,
        (
            "A node that belongs to a cluster is different",
            "its model answers only the node itself and the cluster's primary",
            "the web search of a DGX Spark or Linux node only the node itself",
        ),
    ),
    "connect: a node that waits for its first primary": (
        *ENABLE,
        (
            "A DGX Spark or Linux node that still waits for its first primary shares nothing",
            "its web search answers only the node itself",
        ),
    ),
    "connect: the networks of a Windows node": (
        *ENABLE,
        ("only on networks set to Private or Domain in Windows, not on Public ones",),
    ),
    "connect: port 443 stays open": (
        *ENABLE,
        ("port 443", "`--no-web` and `ragon-admin node disable` close port 3100", "not port 443"),
    ),
    "windows: the networks its installer opens": (
        "nodes/windows.md",
        "What works",
        ("set to Private or Domain in Windows, not on Public ones",),
    ),
    "connect: a node from an earlier version": (
        *ENABLE,
        (
            "A node that joined its cluster with an earlier version stays open until",
            "`ragon-admin node upgrade <name>` for a DGX Spark or Linux node",
            "`ragon-admin node add` for a Windows node",
        ),
    ),
    "web: opening it serves one account": (
        "apps/web.md",
        "Open Ragon",
        (SERVED, "another account is refused"),
    ),
    "web: both ways to sign in": ("apps/web.md", "Open Ragon", (SIGN_IN,)),
    "accounts: the web page serves one account": (
        "nodes/accounts.md",
        "Signing in on the web",
        (SERVED, "another account is refused"),
    ),
    "accounts: both ways to sign in to the web page": (
        "nodes/accounts.md",
        "Signing in on the web",
        (SIGN_IN,),
    ),
}
# What no page may say, because a row above says otherwise.
NEVER = {
    "any account opens the web page": r"(?:sign(?:s|ed)? in with|password of) (?:a|any) Ragon account",
    "an account closes the model": r"until the node has a \[?Ragon account|answers only people you let in",
    "every sidecar stays on this machine": r"Every sidecar listens on loopback only\.",
    "a link signs the browser in": r"sign this machine's browser in|a link that works once",
    "nothing is encrypted": r"nothing is encrypted on",
    "enabling opens the model": r"can then use the model",
    "--no-web closes the web page": r"leaves port 3100 closed|Keep the web UI on this machine",
    "ragon web answers this machine only": r"in a browser, on this machine only",
    "node disable closes the web page": r"put the web UI and web search back on this machine",
}


@pytest.mark.parametrize("fact", ACCESS)
def test_each_page_says_who_reaches_what(fact: str):
    """The web page, search and the model, each with its exceptions (tracker #3854, #3918, #3972)."""
    page, heading, words = ACCESS[fact]
    section = _section(page, heading)
    assert not [part for part in words if part not in section], section


@pytest.mark.parametrize("claim", NEVER)
def test_no_page_contradicts_who_reaches_what(claim: str):
    pages = [page for page in DOCS.rglob("*.md") if not {"dev", "releases"} & set(page.parts)]
    assert len(pages) > 40
    said = {str(page): " ".join(page.read_text(encoding="utf-8").split()) for page in pages}
    assert not [page for page, text in said.items() if re.search(NEVER[claim], text)]


def test_the_accounts_page_says_a_prompt_without_a_sign_in_is_answered_by_default():
    top = " ".join(_text("nodes/accounts.md").partition("\n## ")[0].split())
    assert "with no sign-in is still answered, unless the node requires one" in top


@pytest.mark.parametrize(
    ("settings", "certified", "address"),
    [
        ({}, False, LOOPBACK),
        ({"advertise": True}, False, EVERY_INTERFACE),
        ({"advertise": True, "web": False}, False, EVERY_INTERFACE),
        ({"advertise": True, "unpaired": True}, False, LOOPBACK),
        ({"advertise": True, "primary": "node-1"}, True, LOOPBACK),
        ({"advertise": True, "primary": "node-1"}, False, EVERY_INTERFACE),
    ],
    ids=["not advertised", "advertised", "no web", "not paired yet", "member", "earlier member"],
)
def test_search_is_shared_as_the_pages_say(tmp_path, monkeypatch, settings, certified, address):
    """The rows on search and on a node of a cluster, in the code that opens the port (#3854)."""
    monkeypatch.setenv("HOME", str(tmp_path))
    NodeSettings.path().parent.mkdir(parents=True)
    NodeSettings.path().write_text(json.dumps(settings), encoding="utf-8")
    if certified:
        ClusterTls.directory().mkdir(parents=True)
        for name in (NODE_FILE, TRUST_FILE):
            (ClusterTls.directory() / name).touch()
    assert NodeSettings.search_bind_address() == address


def _write_the_pages_setting(home: Path) -> None:
    """Writes the setting the privacy page names, in its words, to the file it names."""
    section = _section(*EXPOSURE)
    named = re.search(r"`(\w+ = true)` under `(\[\w+\])` in `~/([^`]+)`", section)
    assert named, section
    config = home / named[3]
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text(f"{named[2]}\n{named[1]}\n", encoding="utf-8")


def test_the_setting_the_privacy_page_names_makes_the_gate_refuse(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    path = ["POST", "/v1/responses", []]
    gate = ModelGateAuth(str(tmp_path), ("127.0.0.1", 1))

    def verdict() -> str:
        written = json.dumps({"enforce": NodeSettings.auth_enforce()})
        (tmp_path / AUTH_FILE).write_text(written, encoding="utf-8")
        return asyncio.run(gate.check(b"POST /v1/responses HTTP/1.1\r\n", *path))["verdict"]

    assert verdict() == "serve"
    _write_the_pages_setting(tmp_path)
    assert verdict() == "refuse"


@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("required", [False, True])
def test_the_setting_the_privacy_page_names_ends_a_start_without_the_check(monkeypatch, required):
    """The real start decides: with the page's setting nothing serves when the check cannot start."""
    if required:
        _write_the_pages_setting(Path.home())
    manager = VLLMServerManager()
    built, _ = _quiet_start(monkeypatch, manager, gate_starts=False)
    if required:
        with pytest.raises(SystemExit, match="auth_enforce"):
            manager.start_server(model="qwen3.8-27b-nvfp4-dflash2", background=False)
    else:
        manager.start_server(model="qwen3.8-27b-nvfp4-dflash2", background=False)
    assert [launch["gate"] for launch in built] == ([True] if required else [True, False])


# In each language: this machine, a node that shares the page, its network, and the one account that gets in.
CARD = {
    "ar": (
        "على عقدة تشاركها",
        "على هذا الجهاز فقط",
        "من شبكتك",
        "بحساب Ragon الذي تخدمه واجهة الويب هذه",
    ),
    "bn": (
        "যে নোড এটি শেয়ার করে সেখানে",
        "শুধু এই মেশিনে",
        "আপনার নেটওয়ার্ক থেকেও",
        "এই ওয়েব UI যে Ragon অ্যাকাউন্টের জন্য চলে",
    ),
    "de": (
        "auf einem freigegebenen Knoten",
        "nur auf diesem Rechner",
        "aus Ihrem Netzwerk",
        "mit dem Ragon-Konto, für das diese",
    ),
    "en": (
        "on a node that shares it",
        "on this machine only",
        "from your network",
        "the Ragon account this web UI serves",
    ),
    "es": (
        "en un nodo que lo comparta",
        "solo en este equipo",
        "desde su red",
        "la cuenta de Ragon a la que sirve esta",
    ),
    "fr": (
        "sur un nœud qui le partage",
        "sur cette machine uniquement",
        "depuis votre réseau",
        "le compte Ragon que sert cette",
    ),
    "ha": (
        "a kan node da yake raba shi",
        "a wannan na'ura kaɗai",
        "daga cibiyar sadarwarka",
        "asusun Ragon da wannan shafin",
    ),
    "hi": (
        "इसे साझा करने वाले नोड पर",
        "केवल इसी मशीन पर",
        "आपके नेटवर्क से भी",
        "उस Ragon खाते से जिसके लिए यह वेब UI",
    ),
    "id": (
        "di node yang membagikannya",
        "hanya di mesin ini",
        "dari jaringan Anda",
        "akun Ragon yang dilayani UI web ini",
    ),
    "ja": (
        "共有しているノードでは",
        "このマシン上のみ",
        "ネットワーク内からも",
        "この Web UI が対象とする Ragon アカウント",
    ),
    "mr": (
        "ते शेअर करणाऱ्या नोडवर",
        "फक्त याच मशीनवर",
        "तुमच्या नेटवर्कमधूनही",
        "हे वेब UI ज्या Ragon खात्यासाठी चालते",
    ),
    "pcm": (
        "for node wey dey share am",
        "for dis machine only",
        "from your network",
        "di Ragon account wey dis web UI dey serve",
    ),
    "pt": (
        "em um nó que o compartilhe",
        "somente nesta máquina",
        "pela sua rede",
        "a conta Ragon que esta interface web atende",
    ),
    "ru": (
        "на узле, который открывает к нему доступ",
        "только на этой машине",
        "из вашей сети",
        "Ragon, которую обслуживает этот",
    ),
    "sw": (
        "kwenye nodi inayoishiriki",
        "kwenye mashine hii tu",
        "kutoka mtandao wako",
        "akaunti ya Ragon inayohudumiwa na UI hii",
    ),
    "te": ("దీన్ని షేర్ చేసే నోడ్‌లో", "ఈ మెషీన్‌లో మాత్రమే", "మీ నెట్‌వర్క్ నుండి", "ఈ వెబ్ UI సేవలందించే Ragon ఖాతాతో"),
    "tr": (
        "onu paylaşan bir düğümde",
        "yalnızca bu makinede",  # noqa: RUF001
        "ağınızdan da",  # noqa: RUF001
        "bu web arayüzünün hizmet verdiği Ragon hesabıyla",  # noqa: RUF001
    ),
    "ur": (
        "اسے شیئر کرنے والے نوڈ پر",
        "صرف اسی مشین پر",
        "آپ کے نیٹ ورک سے بھی",
        "اس Ragon اکاؤنٹ کے ساتھ جس کے لیے یہ ویب UI",
    ),
    "vi": (
        "trên nút có chia sẻ",
        "chỉ trên máy này",
        "từ mạng của bạn",
        "tài khoản Ragon mà giao diện web này phục vụ",
    ),
    "zh": ("在共享它的节点上", "仅限这台机器", "从你的网络访问", "此网页界面所服务的 Ragon 账户"),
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
        "Ask and Work in a browser: on this machine only, or, on a node you enable, also from your "
        "network with the Ragon account this web UI serves.",
        "Ask and Work in a browser: on this machine only, with the Ragon account this web UI serves.",
    ],
)
def test_a_card_without_the_network_or_the_served_account_is_refused(card: str):
    assert _left_out(card, "en")


def test_the_front_page_web_ui_card_names_the_other_devices_in_every_language():
    """A node that shares the web UI serves it to other devices, for one account (tracker #3783)."""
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


def test_the_companies_page_offers_company_sign_in_on_the_web_page_too():
    """enterprise.rs `home_session` signs a browser in at the provider (tracker #1289, #3918)."""
    website = ROOT / "website"
    for entry in json.loads((website / "src/languages.json").read_text("utf-8")):
        code = entry["code"]
        strings = json.loads((website / "i18n/next/companies" / f"{code}.json").read_text("utf-8"))
        row = strings["companies.page_f_oidc"]
        # "still asks for a Ragon user name and password" was the only place of the name in the row.
        assert "OpenID Connect" in row and "Ragon" not in row, (code, row)
        assert row in (website / code / "companies/index.html").read_text("utf-8"), code
        if code == "en":
            assert row.endswith("in the desktop app, the terminal and the web page")


def test_the_message_log_switch_is_named_with_the_file_it_belongs_in():
    """Three config.toml files exist; the hub reads this switch from the user's one (tracker #2908)."""
    cli = (ROOT / "ragon-rs/chat/src/cli.rs").read_text(encoding="utf-8")
    assert "switch_on(user_config_path)" in cli
    assert 'self.home.join(".config/dreamference/config.toml")' in cli

    section = _section("apps/messengers/overview.md", "Message log for the Admin")

    assert "`~/.config/dreamference/config.toml`" in section


def test_browser_use_is_said_to_be_for_linux_and_macos_only():
    """Windows has no agent browser use yet; the desktop preview is not that (tracker #2964)."""
    browser = (ROOT / "ragon-rs/browser/src/lib.rs").read_text(encoding="utf-8")
    assert (
        'can_drive_browser() -> bool {\n    cfg!(any(target_os = "linux", target_os = "macos"))'
        in browser
    )
    only = "on Linux and macOS only"

    assert only in _section("apps/desktop/browser.md", "Ask Ragon to inspect a page")
    assert only in _section("apps/desktop/browser.md", "Let scheduled tasks read web pages")
    assert "On Linux and macOS" in _paragraph(
        "terminal/commands.md", "`ragon browser status [--json]`"
    )


def test_the_install_and_nodes_pages_name_the_mac_memory_exceptions():
    install = next(
        line
        for line in _text("get-started/installation.md").splitlines()
        if "machines with **32 GiB**" in line
    )
    overview = next(
        line
        for line in _text("nodes/overview.md").splitlines()
        if line.startswith("A node needs 64 GB")
    )
    for line in (install, overview):
        assert "48 GB" in line and "M2 or later" in line and "untested" not in line
        assert "M5" in line and "32 GB" in line


def test_the_node_docs_name_the_model_sign_in_setting():
    assert "auth_enforce = true" in _text("reference/privacy.md")


def _network_rows() -> list[str]:
    section = _text("reference/privacy.md").split("## What reaches the network, and when", 1)[1]
    return [line for line in section.split("\n## ", 1)[0].splitlines() if line.startswith("| ")]


def test_the_download_row_names_github_for_the_release_hosted_model_files():
    """The drafter and the sparse head are release assets, not Hugging Face files (tracker #2276)."""
    assert urlsplit(MODELS_RELEASE_URL).hostname == "github.com"
    (row,) = [r for r in _network_rows() if "download a model" in r]
    for words in ("Hugging Face", "GitHub", "drafter", "sparse head"):
        assert words in row, row


def test_the_table_lists_what_remote_access_contacts():
    """The relay box over SSH, NetBird's download and, for public certificates, the CA and DNS provider.

    The provider sees the node's DNS names (tracker #2276).
    """
    rows = _network_rows()
    (relay,) = [r for r in rows if "remote access" in r.lower() and "relay box" in r]
    assert urlsplit(CLIENT_URL).hostname == "github.com"
    for words in ("SSH", "encrypted end to end", "NetBird", "Docker Hub", "GitHub"):
        assert words in relay, relay
    assert urlsplit(ACME_PRODUCTION).hostname.endswith("letsencrypt.org")
    assert urlsplit(CLOUDFLARE_API).hostname == "api.cloudflare.com"
    (certificate,) = [r for r in rows if "certificate" in r]
    for words in ("Let's Encrypt", "Cloudflare", "DNS names", "certificate logs", "lego"):
        assert words in certificate, certificate
