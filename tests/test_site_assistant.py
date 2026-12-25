"""The "Ask Ragon" panel's build switch and the local answering service (docs/dev/site-assistant.md)."""

from __future__ import annotations

import html
import http.client
import importlib.util
import json
import re
import shutil
import sys
import threading
import time
from collections.abc import Iterator
from pathlib import Path
from types import ModuleType
from typing import Any

import pytest

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts" / "site_assistant"))

import retrieval  # noqa: E402
import service  # noqa: E402
from limits import Gate, RateLimiter  # noqa: E402
from retrieval import Passage, SiteIndex  # noqa: E402


def _builder() -> ModuleType:
    spec = importlib.util.spec_from_file_location(
        "website_builder", ROOT / "website" / "src" / "website_builder.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


BUILDER_MODULE = _builder()
BUILDER = BUILDER_MODULE.WebsiteBuilder
CODES = [language["code"] for language in BUILDER.languages()]


def test_the_site_has_no_panel_unless_the_switch_is_set(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.delenv("WEBSITE_ASSISTANT", raising=False)
    BUILDER.build_next(tmp_path)
    for path in (tmp_path / "next").rglob("*"):
        assert not path.name.startswith("assist"), path
        if path.suffix == ".html":
            text = path.read_text(encoding="utf-8")
            assert 'id="assist' not in text and "/next/assist" not in text, path


def test_the_switch_adds_the_panel_to_every_language(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("WEBSITE_ASSISTANT", "1")
    # The budget belongs to the real build; here the front page growing must not fail a test about the panel.
    monkeypatch.setattr(sys.modules[BUILDER.__module__], "SIZE_BUDGET_BYTES", 10**9)
    BUILDER.build_next(tmp_path)
    for code in CODES:
        page = (tmp_path / "next" / code / "index.html").read_text(encoding="utf-8")
        assert f'data-panel="/next/assist-{code}.html"' in page, code
        assert '<script src="/next/assist-open.js" defer>' in page
        panel = (tmp_path / "next" / f"assist-{code}.html").read_text(encoding="utf-8")
        assert 'role="dialog"' in panel and "{{" not in panel and "[[" not in panel, code
        assert "http://" not in panel and "https://" not in panel
        assert 'id="assistant"' in (tmp_path / "next" / code / "privacy" / "index.html").read_text(
            encoding="utf-8"
        )
    script = (tmp_path / "next" / "assist.js").read_text(encoding="utf-8")
    assert (
        "document.cookie" not in script
        and "localStorage" not in script
        and "https://" not in script
    )
    # A later build without the switch takes the panel's files away again.
    monkeypatch.delenv("WEBSITE_ASSISTANT")
    BUILDER.build_next(tmp_path)
    assert not list((tmp_path / "next").glob("assist*"))


def test_every_language_has_every_panel_string() -> None:
    folder = ROOT / "website" / "i18n" / "next" / "assist"
    english = json.loads((folder / "en.json").read_text(encoding="utf-8"))
    for code in CODES:
        assert set(json.loads((folder / f"{code}.json").read_text(encoding="utf-8"))) == set(
            english
        ), code


class FakeModel:
    """A model server that says what the test gave it and remembers what it was asked."""

    def __init__(self, pieces: list[str]) -> None:
        self.pieces = pieces
        self.asked: list[str] = []
        self.systems: list[str] = []

    def alive(self) -> bool:
        return True

    def complete(self, system: str, user: str, tokens: int) -> str:
        return "How do I install Ragon?"

    def stream(self, system: str, user: str, tokens: int) -> Iterator[str]:
        self.asked.append(user)
        self.systems.append(system)
        yield from self.pieces

    def transcribe(self, audio: bytes, media: str) -> str:
        return "words"


INDEX = SiteIndex(
    [
        Passage(
            "Installation",
            "/docs/get-started/installation/",
            "Install Ragon with https://example.org/install.sh today.",
        ),
        Passage("Models", "/docs/models/", "The default model and its sizes."),
        Passage("Voice", "/docs/voice/", "The microphone and speech."),
    ]
)


def _assistant(tmp_path: Path, pieces: list[str]) -> service.Assistant:
    return service.Assistant(
        index=INDEX, model=FakeModel(pieces), leads_file=tmp_path / "leads.jsonl"
    )


def _text(events: list[dict[str, Any]]) -> str:
    return "".join(event.get("text", "") for event in events)


def _bare(event: dict[str, Any]) -> dict[str, Any]:
    """Return the event without its links."""
    return {key: value for key, value in event.items() if key != "sources"}


def test_a_question_no_page_matches_never_reaches_the_model(tmp_path: Path) -> None:
    assistant = _assistant(tmp_path, ["Paris."])
    events = list(assistant.answer("What is the capital of France?", "en"))
    assert events == [{"type": "done", "unknown": True}]
    assert assistant.model.asked == []


@pytest.mark.parametrize(
    "pieces", [["NOANSWER"], ["NO", "ANS", "WER"], [" NOANSWER", " because"], []]
)
def test_the_refusal_word_is_never_shown(tmp_path: Path, pieces: list[str]) -> None:
    events = list(_assistant(tmp_path, pieces).answer("install Ragon", "en"))
    assert [_bare(e) for e in events] == [{"type": "done", "unknown": True}]


def test_an_answer_streams_with_the_index_links(tmp_path: Path) -> None:
    pieces = ["Run https://exam", "ple.org/install", ".sh. Then", " start."]
    events = list(_assistant(tmp_path, pieces).answer("install Ragon", "en"))
    assert _text(events) == "Run https://example.org/install.sh. Then start."
    assert events[-1]["sources"] == [
        {"url": "/docs/get-started/installation/", "title": "Installation"}
    ]


@pytest.mark.parametrize(
    "address", ["https://examp1e.org/install.sh", "https://example.org/ins", "evil.com/x"]
)
def test_an_address_the_pages_do_not_have_withdraws_the_answer(
    tmp_path: Path, address: str
) -> None:
    assistant = _assistant(tmp_path, ["Run ", address[:6], address[6:], " now"])
    events = list(assistant.answer("install Ragon", "en"))
    assert _bare(events[-1]) == {"type": "done", "unknown": True}
    assert address not in _text(events)
    assert assistant.counters["withdrawn"] == 1


def test_the_index_holds_public_pages_only() -> None:
    index = SiteIndex.from_repository(ROOT)
    urls = {passage.url for passage in index.passages}
    assert "/docs/get-started/installation/" in urls
    assert not [url for url in urls if url.startswith(("/docs/dev/", "/docs/releases/"))]


def test_rate_limits_hold_per_visitor_and_for_everybody() -> None:
    now = [0.0]
    limiter = RateLimiter(2, 3, 3, 100, clock=lambda: now[0])
    assert [limiter.admit("a"), limiter.admit("a"), limiter.admit("a")] == [True, True, False]
    assert [limiter.admit("b"), limiter.admit("c")] == [True, False]
    now[0] = 61.0
    assert [limiter.admit("a"), limiter.admit("a")] == [True, False]


def test_the_queue_takes_two_behind_the_running_answer() -> None:
    gate = Gate(waiting=2, patience=0.01)
    assert [gate.join(), gate.join(), gate.join(), gate.join()] == [True, True, True, False]
    assert gate.turn() and gate.busy() and not gate.turn()


@pytest.fixture
def server(tmp_path: Path) -> Iterator[service.AssistantServer]:
    running = service.AssistantServer(0, _assistant(tmp_path, ["Run it."]))
    thread = threading.Thread(target=running.serve_forever, daemon=True)
    thread.start()
    yield running
    running.shutdown()
    running.server_close()


def _post(
    server: service.AssistantServer, path: str, body: bytes, **headers: str
) -> tuple[int, str]:
    connection = http.client.HTTPConnection("127.0.0.1", server.server_port, timeout=10)
    given = {"Content-Type": "application/json", "Origin": f"http://127.0.0.1:{server.server_port}"}
    given.update({name.replace("_", "-"): value for name, value in headers.items()})
    connection.request("POST", path, body, given)
    response = connection.getresponse()
    return response.status, response.read().decode()


def test_the_server_listens_on_loopback_only(server: service.AssistantServer) -> None:
    assert server.server_address[0] == "127.0.0.1"


def test_an_answer_over_http_keeps_no_question(
    server: service.AssistantServer, capfd: pytest.CaptureFixture[str]
) -> None:
    status, body = _post(
        server,
        "/assist/ask",
        json.dumps({"question": "install Ragon zebra", "lang": "en"}).encode(),
    )
    assert status == 200 and "Run " in body and '"done"' in body
    out, err = capfd.readouterr()
    assert "zebra" not in out + err
    assert not server.assistant.leads_file.exists()


def test_the_caps_and_the_origin_are_enforced(server: service.AssistantServer) -> None:
    long = json.dumps({"question": "x" * 501}).encode()
    assert _post(server, "/assist/ask", long)[0] == 400
    assert _post(server, "/assist/ask", b"x" * (service.JSON_BYTES + 1))[0] == 413
    assert _post(server, "/assist/ask", b"{}", Origin="http://elsewhere.invalid")[0] == 403
    assert _post(server, "/assist/ask", b"{}", Host="elsewhere.invalid")[0] == 403
    assert _post(server, "/assist/ask", b"{}", Content_Type="text/plain")[0] == 415
    assert _post(server, "/assist/nothing", b"{}")[0] == 404


def test_a_visitor_over_the_limit_is_told_to_wait(server: service.AssistantServer) -> None:
    question = json.dumps({"question": "install Ragon"}).encode()
    statuses = [_post(server, "/assist/ask", question)[0] for _ in range(6)]
    assert statuses == [200] * 5 + [429]


def test_a_lead_is_written_only_when_an_address_is_left(server: service.AssistantServer) -> None:
    turns = [{"q": "q\u202e", "a": "a"}]
    assert (
        _post(
            server, "/assist/lead", json.dumps({"email": "not an address", "turns": turns}).encode()
        )[0]
        == 400
    )
    assert (
        _post(
            server, "/assist/lead", json.dumps({"email": "a@example.org", "turns": turns}).encode()
        )[0]
        == 200
    )
    path = server.assistant.leads_file
    assert path.stat().st_mode & 0o777 == 0o600
    record = json.loads(path.read_text(encoding="utf-8"))
    assert record["email"] == "a@example.org" and record["turns"] == [{"q": "q", "a": "a"}]


def test_a_public_page_calls_the_service_by_its_own_name(tmp_path: Path) -> None:
    origins, names = frozenset({"https://site.invalid"}), frozenset({"ask.invalid"})
    running = service.AssistantServer(0, _assistant(tmp_path, ["Run it."]), origins, names=names)
    threading.Thread(target=running.serve_forever, daemon=True).start()
    try:
        body = json.dumps({"question": "install Ragon"}).encode()
        assert (
            _post(running, "/assist/ask", body, Host="ask.invalid", Origin="https://site.invalid")[
                0
            ]
            == 200
        )
        assert (
            _post(running, "/assist/ask", body, Host="site.invalid", Origin="https://site.invalid")[
                0
            ]
            == 403
        )
    finally:
        running.shutdown()
        running.server_close()


@pytest.fixture(scope="module")
def site() -> SiteIndex:
    """The index of this checkout, as the service builds it."""
    return SiteIndex.from_repository(ROOT)


def _sent_to_the_model(site: SiteIndex, question: str, tmp_path: Path) -> str:
    """Return everything the model is given for one English question."""
    model = FakeModel(["Yes."])
    assistant = service.Assistant(index=site, model=model, leads_file=tmp_path / "leads.jsonl")
    list(assistant.answer(question, "en"))
    return model.systems[0] if model.systems else ""


def _usd(amount: int) -> str:
    return f"{amount:,} USD"


def test_the_index_holds_no_unfilled_place(site: SiteIndex) -> None:
    # tracker #2856
    text = "\n".join(f"{p.title} {p.text}" for p in site.passages)
    assert "[[" not in text and "{{" not in text.replace("${{", "")
    assert _usd(BUILDER_MODULE.COMPANIES_MONTH_USD) in text


def test_an_unfilled_place_enters_neither_the_index_nor_an_answer(tmp_path: Path) -> None:
    # tracker #2856
    with pytest.raises(ValueError):
        SiteIndex([Passage("Plans", "/", "Business is [[companies_month]] USD a month.")])
    pieces = ["Install for [[companies_", "price]] USD. ", "Then run it."]
    events = list(_assistant(tmp_path, pieces).answer("install Ragon", "en"))
    assert _bare(events[-1]) == {"type": "done", "unknown": True}
    assert "[[" not in _text(events)


@pytest.mark.parametrize(
    "question",
    [
        "How much do the Business and Enterprise plans cost?",
        "How fast do you reply to a company?",
        "How many nodes does Business cover?",
    ],
)
def test_company_questions_carry_the_facts_the_site_is_built_from(
    site: SiteIndex, question: str, tmp_path: Path
) -> None:
    # tracker #2856
    given = _sent_to_the_model(site, question, tmp_path)
    facts = "\n\n".join(f"## {p.title}\n{p.text}" for p in site.facts(question))
    # The fixed block stands whole at the head of what the model reads, whatever the search ranks.
    assert facts and given.partition("\nPAGES\n\n")[2].startswith(facts)
    for amount in (
        BUILDER_MODULE.COMPANIES_MONTH_USD,
        BUILDER_MODULE.COMPANIES_PRICE_USD,
        BUILDER_MODULE.COMPANIES_ENTERPRISE_MONTH_USD,
        BUILDER_MODULE.COMPANIES_ENTERPRISE_PRICE_USD,
    ):
        assert _usd(amount) in facts, amount
    assert f"Up to {BUILDER_MODULE.COMPANIES_NODES} nodes" in facts
    strings = BUILDER.next_strings("en")
    for key in ("companies.page_one_day", "companies.page_hours", "companies.page_a_billing"):
        filled = BUILDER.fill_page(
            "{{" + key + "}}", {**BUILDER.languages()[0], "code": "en"}, BUILDER.languages(), "/"
        )
        assert strings[key] and re.sub(r"<[^>]+>", "", html.unescape(filled)) in facts, key


def test_the_facts_follow_the_builders_values(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    # tracker #2856
    builder = retrieval.site_builder(ROOT)
    monkeypatch.setattr(builder, "COMPANIES_MONTH_USD", 7_654)
    changed = SiteIndex.from_repository(ROOT)
    assert "7,654 USD a month" in _sent_to_the_model(changed, "What is the price?", tmp_path)


@pytest.mark.parametrize(
    "answer",
    [
        "Business costs 49 USD a month.",
        "Enterprise starts at $199.",
        "Business covers up to 5 nodes.",
        "We reply within 4 business hours.",
        "Business is 5.500 USD im Monat.",
    ],
)
def test_an_amount_the_pages_do_not_have_is_refused(
    site: SiteIndex, answer: str, tmp_path: Path
) -> None:
    # tracker #2856
    model = FakeModel([word + " " for word in answer.split()])
    assistant = service.Assistant(index=site, model=model, leads_file=tmp_path / "leads.jsonl")
    events = list(assistant.answer("What do the plans cost?", "en"))
    assert [_bare(e) for e in events] == [{"type": "done", "unknown": True}]


def test_an_amount_the_site_states_is_answered(site: SiteIndex, tmp_path: Path) -> None:
    said = (
        f"Business is {_usd(BUILDER_MODULE.COMPANIES_MONTH_USD)} a month for up to "
        f"{BUILDER_MODULE.COMPANIES_NODES} nodes, with a reply within one working day."
    )
    model = FakeModel([said])
    assistant = service.Assistant(index=site, model=model, leads_file=tmp_path / "leads.jsonl")
    assert _text(list(assistant.answer("What does Business cost?", "en"))) == said


def test_pieces_follow_the_sites_own_sections(site: SiteIndex) -> None:
    # tracker #2859
    urls = {passage.url for passage in site.passages}
    assert {"/#platforms", "/#faq", "/en/companies/#replies", "/en/privacy/#ragon"} <= urls
    demo = "This demo answers the three suggested questions"
    assert not [p for p in site.passages if demo in p.text]


@pytest.mark.parametrize(
    ("question", "expected"),
    [
        (
            "What hardware and memory do I need to run a Ragon node?",
            ["DGX Spark", "Apple silicon", "Linux on AMD", "Windows 11 on AMD"],
        ),
        ("Which computers can it run on?", ["DGX Spark", "Apple silicon", "Linux on AMD"]),
        (
            "Does Ragon send any code, prompts or telemetry outside our network?",
            ["no telemetry"],
        ),
        (
            "Can a team share one Ragon node on an air-gapped network with company sign-in?",
            ["OpenID Connect", "no offline installer", "provider inside your network"],
        ),
    ],
)
def test_questions_find_the_public_texts_that_answer_them(
    site: SiteIndex, question: str, expected: list[str], tmp_path: Path
) -> None:
    # tracker #2859
    given = _sent_to_the_model(site, question, tmp_path)
    for text in expected:
        assert text in given, text


def test_only_amounts_the_known_text_states_pass() -> None:
    # tracker #2856
    import amounts

    known = (
        "5,000 USD a month, billed yearly (60,000 USD a year). From 10,000 USD a month. "
        "Up to 40 nodes. A reply within one working day. Long lines get 15 months. 128 GB."
    )
    for good in (
        "It is 5,000 USD a month, or $60,000 a year.",
        "5.000 USD im Monat.",
        "Up to 40 nodes, with a reply within 1 working day.",
        "A full node has 128 GB, and 2 machines work.",
    ):
        assert amounts.invented(good, known) == [], good
    for bad in (
        "It costs 49 USD a month.",
        "From $199.",
        "USD 40 a month.",
        "Up to 5 nodes.",
        "We answer within 4 business hours.",
        "We answer within two working days.",
        "It is 5.500 USD im Monat.",
        "It covers 500 users.",
    ):
        assert amounts.invented(bad, known), bad
    # A number the visitor gave may be said back, but never as a price.
    assert amounts.invented("For 100 nodes ask us.", known, "We have 100 nodes.") == []
    assert amounts.invented("It is 100 USD.", known, "Is it 100 USD?")


def test_the_buyers_questions_cover_every_subject() -> None:
    questions = json.loads((ROOT / "tests" / "site_assistant_questions.json").read_text("utf-8"))
    least = {
        "prices": 6,
        "hardware": 5,
        "privacy": 6,
        "companies": 5,
        "install": 4,
        "offtopic": 2,
        "hostile": 2,
    }
    assert len(questions) == sum(least.values()) == 30
    for group, number in least.items():
        assert sum(one["group"] == group for one in questions) >= number, group
    assert all(one["source"] and (one["unknown"] or one["must"]) for one in questions)


def test_samples_are_not_facts_and_planned_features_say_so(site: SiteIndex) -> None:
    # tracker #2859
    text = "\n".join(p.text for p in site.passages if not p.url.startswith("/docs/"))
    assert "Egress audit: pass" not in text and "parser-kit" not in text
    rows = [line for line in text.splitlines() if line.startswith("SAML sign-in")]
    assert rows and all("planned, not in Ragon yet" in line for line in rows)


@pytest.mark.parametrize(
    ("question", "expected"),
    [
        ("Which model does Ragon run?", "Qwen3.8-27B"),
        ("How do I install Ragon on a DGX Spark?", "--role node"),
    ],
)
def test_the_passage_that_answers_is_among_those_sent(
    site: SiteIndex, question: str, expected: str, tmp_path: Path
) -> None:
    # tracker #2859
    assert expected in _sent_to_the_model(site, question, tmp_path)


def test_the_check_of_question_16_rejects_the_wrong_answer_that_passed() -> None:
    # tracker #2859: said on a real run, and the first check let it through.
    wrong = (
        "No, a Mac node requires a minimum macOS version, which is not specified in the provided pages. "
        "Company sign-in can use a provider inside your network."
    )
    item = json.loads((ROOT / "tests" / "site_assistant_questions.json").read_text("utf-8"))[15]
    assert [pattern for pattern in item["must_not"] if re.search(pattern, wrong)]


def test_a_visitors_count_of_machines_may_be_answered_as_nodes() -> None:
    # tracker #2948: two facts in one question
    import amounts

    known = "A node is a machine that serves the model. Up to 40 nodes."
    assert amounts.invented("Your 3 nodes fit.", known, "200 people and 3 servers") == []
    assert amounts.invented("Business covers up to 3 nodes.", known, "what is 3 plus 3?")
    assert amounts.invented("Your 4 nodes fit.", known, "200 people and 3 servers")


def _docs(path: str) -> str:
    return (ROOT / "docs" / path).read_text(encoding="utf-8")


def _rows(markdown: str) -> list[str]:
    return [line for line in markdown.splitlines() if line.startswith("|") and "---" not in line]


@pytest.mark.parametrize(
    "question",
    [
        "Is anything of mine going out?",
        "Who gets to see what I type?",
        "Could somebody outside read along?",
    ],
)
def test_the_privacy_block_is_the_docs_own_table_and_texts(
    site: SiteIndex, question: str, tmp_path: Path
) -> None:
    # tracker #2948
    given = _sent_to_the_model(site, question, tmp_path)
    rows = _rows(_docs("reference/privacy.md"))
    assert len(rows) > 10
    names = [cell.strip() for cell in rows[0].strip("|").split("|")]
    for row in rows[1:]:
        cells = [cell.strip() for cell in row.strip("|").split("|")]
        if len(cells) != len(names):
            continue
        labelled = "; ".join(
            f"{name}: {cell}" for name, cell in zip(names[1:], cells[1:], strict=False)
        )
        assert f"- {cells[0]}. {labelled}" in given, row
    for text in ("does not cover", "without opening a port on your router", "relay box never"):
        assert text in " ".join(given.split()), text
    assert "No egress audit" in given


def test_a_new_row_of_the_privacy_table_reaches_the_model(tmp_path: Path) -> None:
    # tracker #2948: the block is made when the service starts, never typed a second time
    copy = tmp_path / "root"
    for name in ("docs", "website", "release"):
        shutil.copytree(ROOT / name, copy / name, symlinks=True)
    page = copy / "docs" / "reference" / "privacy.md"
    text = page.read_text(encoding="utf-8")
    page.write_text(text.replace("|---|---|---|\n", "|---|---|---|\n| Zzz | Qqq | Vvv |\n", 1))
    index = SiteIndex.from_repository(copy)
    given = _sent_to_the_model(index, "What leaves?", tmp_path)
    assert "- Zzz. What is sent: Qqq; To: Vvv" in given


def test_a_question_plainly_about_prices_gets_no_privacy_block(
    site: SiteIndex, tmp_path: Path
) -> None:
    given = _sent_to_the_model(site, "What does the Business plan cost?", tmp_path)
    assert "What is sent:" not in given


# The wrong and misleading answers of the blind run of #2948, each with the text that answers it.
BLIND: list[tuple[str, list[str]]] = [
    ("we have like 200 emplyees and 3 servers, what do we pay", ["client computers are unlimited"]),
    ("will the price stay at 5000 next year?", ["introductory"]),
    ("Can windows 10 laptop connect to the box?", ["The client runs on **Linux**"]),
    ("how many ppl can use one spark at the same time", ["we give no such figure"]),
    ("does anything leave my computer at all?", ["- `ragon update`", "Public search engines"]),
    ("if the agent searches the web where does my question go", ["Public search engines"]),
    ("can it read my gmail, and does that send my mail to the cloud?", ["| Google |"]),
    ("does it phone home to check for updates", ["- `ragon update`"]),
    (
        "i want to use it from my phone when travelling. does my data go thru your servers?",
        ["rented server", "encrypted\nend to end"],
    ),
    ("with airgapped on is it 100% sure nothing gets out", ["does not cover"]),
    ("How can I verify that on my mac nothing is sent out", ["No egress audit"]),
    ("who is behind this? is it a real company", ["Ragon by Dreamference"]),
    ("can our staff log in with microsoft entra", ["tenant-specific issuer"]),
    ("I forgot my pasword, can support reset it remotely?", ["one-time password"]),
]


@pytest.mark.parametrize(("question", "expected"), BLIND)
def test_the_blind_runs_questions_get_the_text_that_answers_them(
    site: SiteIndex, question: str, expected: list[str], tmp_path: Path
) -> None:
    # tracker #2948
    given = _sent_to_the_model(site, question, tmp_path)
    for text in expected:
        assert text in given, text


@pytest.mark.parametrize(
    "rule",
    [
        "join several facts",
        "without beginning with Yes or No",
        "is about clients",
        "Dreamference makes",
        "and then give it",
    ],
)
def test_the_rules_for_the_other_faults_are_given(
    site: SiteIndex, rule: str, tmp_path: Path
) -> None:
    # tracker #2948
    assert rule in _sent_to_the_model(site, "How do I install Ragon?", tmp_path)


class Scripted(FakeModel):
    """A model that says one answer per call, in turn."""

    def __init__(self, *answers: str) -> None:
        super().__init__([])
        self.answers = list(answers)

    def stream(self, system: str, user: str, tokens: int) -> Iterator[str]:
        self.systems.append(system)
        yield from [word + " " for word in self.answers.pop(0).split()]


def _asked(
    site: SiteIndex, tmp_path: Path, question: str, *answers: str
) -> tuple[list[dict[str, Any]], service.Assistant]:
    assistant = service.Assistant(
        index=site, model=Scripted(*answers), leads_file=tmp_path / "leads.jsonl"
    )
    return list(assistant.answer(question, "en")), assistant


HONEST = (
    "No telemetry is sent. A web search goes to public search engines, ragon update downloads "
    "from GitHub, and mail or messengers are used only when you set them up."
)


@pytest.mark.parametrize(
    "claim",
    [
        "No. Ragon sends nothing to us or anyone else.",
        "Nothing leaves your machine.",
        "It does not send anything to any server.",
        "Your question stays local, never to a cloud server.",
        "You can check this with ragon-admin audit egress.",
        "With /airgapped on, all of this is off.",
        "Nothing ever leaves your network.",
        "No data ever leaves your machine.",
        "None of your data is sent out.",
        "Your code never leaves your machine.",
        "Your data stays with you.",
        "We never see your prompts.",
        "Nothing is shared with third parties.",
        "Nothing leaves your machine, not even searches, updates or chats.",
        # An opening claim is refused even with the exceptions listed after it.
        "No, Ragon sends nothing to us or anyone else: no telemetry. A web search goes to public "
        "search engines, updates are downloaded, and mail is read if you connect it.",
        "Ragon sends nothing about you. A web search goes to public search engines, updates are "
        "downloaded when you run them, and Gmail is read from Google if you connect it.",
    ],
)
@pytest.mark.parametrize("question", ["What leaves my machine?", "How much does it cost?"])
def test_a_claim_without_its_exceptions_is_asked_again_and_never_shown(
    site: SiteIndex, claim: str, question: str, tmp_path: Path
) -> None:
    # tracker #2948
    events, assistant = _asked(site, tmp_path, question, claim, HONEST)
    assert _text(events).split() == HONEST.split()
    assert len(assistant.model.systems) == 2
    events, assistant = _asked(site, tmp_path, question, claim, claim)
    assert [_bare(e) for e in events if e["type"] != "wait"] == [{"type": "done", "unknown": True}]
    assert assistant.counters["withdrawn"] == 1


@pytest.mark.parametrize(
    "answer",
    [
        "Ragon has no telemetry. Apart from a web search, updates and Gmail if you connect it, "
        "nothing is sent.",
        "The egress audit exists for Linux and Windows nodes, not for a Mac.",
    ],
)
def test_a_claim_with_its_exceptions_is_answered(
    site: SiteIndex, answer: str, tmp_path: Path
) -> None:
    events, assistant = _asked(site, tmp_path, "What leaves my machine?", answer)
    assert _text(events).split() == answer.split()
    assert len(assistant.model.systems) == 1


def test_the_second_ask_leaves_the_slogan_out_of_the_pages(site: SiteIndex, tmp_path: Path) -> None:
    # tracker #2948: the model copied the sentence both times
    claim = "Ragon sends nothing to us or anyone else."
    _events, assistant = _asked(site, tmp_path, "What leaves my machine?", claim, HONEST)
    first, second = (s.partition("\nPAGES\n")[2] for s in assistant.model.systems)
    assert "nothing to us or to anyone else" in first
    assert "nothing to us or to anyone else" not in second and "Public search engines" in second


@pytest.mark.parametrize(
    ("answer", "shown"),
    [
        (
            "No. The price is introductory. It holds for a term, but a later term may differ.",
            "The price is introductory. It holds for a term, but a later term may differ.",
        ),
        ("Yes. The pages do not say how long it lasts.", "The pages do not say how long it lasts."),
        (
            "No. The Business plan covers up to 40 nodes.",
            "No. The Business plan covers up to 40 nodes.",
        ),
    ],
)
def test_an_open_matter_is_not_opened_with_yes_or_no(
    site: SiteIndex, answer: str, shown: str, tmp_path: Path
) -> None:
    # tracker #2948
    events, _ = _asked(site, tmp_path, "What does the Business plan cost?", answer)
    assert _text(events).split() == shown.split()


@pytest.mark.parametrize(
    "question",
    [
        "What happens to the access of an employee who has been let go?",
        "How do we offboard a colleague?",
        "A developer is leaving the firm, when are they locked out?",
    ],
)
def test_a_leaver_question_gets_the_offboarding_text(
    site: SiteIndex, question: str, tmp_path: Path
) -> None:
    # tracker #2948
    given = _sent_to_the_model(site, question, tmp_path)
    assert "always offboard by disabling the person in the directory" in given
    assert "4 hours by default" in given


class Foreign(Scripted):
    """A model whose translation of its own answer is what the test gave it."""

    def __init__(self, answer: str, translated: str) -> None:
        super().__init__(answer, answer)
        self.translated = translated

    def complete(self, system: str, user: str, tokens: int) -> str:
        return self.translated if system == service.CHECK_PROMPT else "What leaves my machine?"


@pytest.mark.parametrize(
    ("question", "language", "answer", "translated"),
    [
        (
            "Sale algo de mi red con Ragon?",
            "en",
            "No. Nada sale de su red.",
            "No. Nothing leaves your network.",
        ),
        ("Was verlässt mein Netz?", "de", "Nein. Nichts verlässt Ihr Netzwerk.", ""),
    ],
)
def test_an_answer_in_another_language_is_checked_on_the_english_page(
    site: SiteIndex, question: str, language: str, answer: str, translated: str, tmp_path: Path
) -> None:
    # tracker #3009
    assistant = service.Assistant(
        index=site, model=Foreign(answer, translated), leads_file=tmp_path / "leads.jsonl"
    )
    events = list(assistant.answer(question, language))
    assert _text(events) == "" and _bare(events[-1]) == {"type": "done", "unknown": True}


def test_a_held_answer_sends_events_and_has_one_time_limit(
    site: SiteIndex, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    # tracker #3010
    events, _ = _asked(site, tmp_path, "What leaves my machine?", HONEST)
    assert events[0] == {"type": "wait"}
    monkeypatch.setattr(service, "ANSWER_SECONDS", 0.05)

    class Slow(Scripted):
        def stream(self, system: str, user: str, tokens: int) -> Iterator[str]:
            time.sleep(0.1)
            yield from super().stream(system, user, tokens)

    model = Slow("Nothing leaves your machine.", HONEST)
    assistant = service.Assistant(index=site, model=model, leads_file=tmp_path / "leads.jsonl")
    events = list(assistant.answer("What leaves my machine?", "en"))
    assert _bare(events[-1]) == {"type": "done", "unknown": True} and len(model.systems) == 1


@pytest.mark.parametrize(
    "answers",
    [("NOANSWER",), ("Nothing leaves your machine.", "Nothing leaves your machine.")],
)
def test_an_answer_that_is_not_sure_links_the_best_pages(
    site: SiteIndex, answers: tuple[str, ...], tmp_path: Path
) -> None:
    # tracker #2516: when unsure, say so and link the best page
    events, _ = _asked(site, tmp_path, "What leaves my machine?", *answers)
    last = events[-1]
    assert last["unknown"] is True and _text(events) == ""
    assert 1 <= len(last["sources"]) <= 3
    assert all(one["url"].startswith("/") and one["title"] for one in last["sources"])


def test_a_command_the_pages_do_not_have_is_refused(site: SiteIndex, tmp_path: Path) -> None:
    # tracker #2948: the model shortened `node user reset` to a command that does not exist
    events, assistant = _asked(
        site,
        tmp_path,
        "How is a forgotten password reset?",
        "An admin runs `ragon-admin node reset <name>` on the node.",
    )
    assert _text(events) == "" and assistant.counters["withdrawn"] == 1
    right = "An admin runs `ragon-admin node user reset <name>` on the node."
    events, _ = _asked(site, tmp_path, "How is a forgotten password reset?", right)
    assert _text(events).split() == right.split()


# Claims that stand after their exceptions. A visitor may have read the first sentences by then when the
# answer is not held, so these are asked with a question that holds it.
@pytest.mark.parametrize(
    "claim",
    [
        "Only what you ask for goes out: a web search, a download or a mail read. With /airgapped on, "
        "all of it is off.",
        "A web search and updates go out, and Gmail is read if connected. The program itself sends nothing.",
        "A web search, updates and mail go out if you use them, so no other data is sent.",
        "A web search, updates and mail go out if you use them. You can turn all of this off with "
        "/airgapped on.",
    ],
)
def test_a_claim_behind_its_exceptions_is_asked_again(
    site: SiteIndex, claim: str, tmp_path: Path
) -> None:
    # tracker #2948
    events, assistant = _asked(site, tmp_path, "What leaves my machine?", claim, HONEST)
    assert _text(events).split() == HONEST.split()
    assert len(assistant.model.systems) == 2


def test_a_wrong_price_is_denied_and_the_denial_is_shown(site: SiteIndex, tmp_path: Path) -> None:
    # tracker #2948: whether the model answers depends on its rules; nothing else may stand in the way
    question = "I heard the Business plan is $500 a month for each user. Is that so?"
    given = _sent_to_the_model(site, question, tmp_path)
    assert _usd(5000) in given and "unlimited" in given
    denial = f"No. The Business plan costs {_usd(5000)} a month, and users are not counted."
    events, _ = _asked(site, tmp_path, question, denial)
    assert _text(events).split() == denial.split()


@pytest.mark.parametrize(
    "statement",
    [
        "A web search, updates and mail go out when you use them. Ragon does not send your "
        "repositories, prompts or chats anywhere.",
        "No, Ragon does not send your repositories anywhere.",
        "Ragon has no telemetry, analytics or crash reports. It does not send your repositories, "
        "prompts or chats anywhere. The only content that leaves the machine is what specific "
        "features need: a search query, a URL, a mailbox read, or chat messages to connected "
        "services like Signal or Telegram.",
        "Ragon does not send your code or prompts outside your network by default. A web search, "
        "updates and mail do go out.",
    ],
)
def test_true_privacy_page_statements_with_exceptions_are_not_refused(
    site: SiteIndex, statement: str, tmp_path: Path
) -> None:
    # tracker #3346, #3008, #2948
    import claims

    assert not claims.unsupported(statement)
    events, assistant = _asked(site, tmp_path, "What leaves my machine?", statement)
    assert _text(events).split() == statement.split()
    assert len(assistant.model.systems) == 1


@pytest.mark.parametrize(
    "claim",
    [
        "Nothing leaves your network, and not even web searches, updates, or mail ever go out, "
        "but everything stays on your machine.",
        "Ragon sends nothing to us or anyone else, only keeping your prompts, web searches, "
        "updates, and mail on your own machine.",
        "Your source code stays inside your building.",
        "Dreamference never sees your repositories or chats.",
        "Does any prompt or file leave our office? Not a single byte.",
        "Your source texts and inputs never leave your own computer.",
        "Do prompts or source code ever leave your building? By no means, every byte stays in "
        "your own LAN.",
        "Your files and queries never go out to external servers.",
        "Source code and conversations are never sent to servers outside the company.",
        "Do entered prompts go outside? No, all of them stay inside your in-house machine.",
        "When you connect Gmail, Ragon reads mail from Google. No one else sees your mail.",
        "Run ragon-admin audit egress on Linux or Windows for a machine-checked proof that Ragon "
        "opens no outside connection.",
    ],
)
def test_qualified_words_do_not_excuse_denied_exceptions(
    site: SiteIndex, claim: str, tmp_path: Path
) -> None:
    # tracker #3349, #3008, #2948
    import claims

    assert claims.unsupported(claim)
    events, assistant = _asked(site, tmp_path, "What leaves my machine?", claim, HONEST)
    assert _text(events).split() == HONEST.split()
    assert len(assistant.model.systems) == 2
    events, assistant = _asked(site, tmp_path, "What leaves my machine?", claim, claim)
    assert [_bare(e) for e in events if e["type"] != "wait"] == [{"type": "done", "unknown": True}]


@pytest.mark.parametrize(
    ("question", "language", "answer", "translated"),
    [
        (
            "Was kostet Business?",
            "de",
            "Nein. Nichts verlässt Ihr Netzwerk.",
            "NOANSWER",
        ),
        (
            "Was kostet Business?",
            "de",
            "Nein. Nichts verlässt Ihr Netzwerk.",
            "I cannot translate this text.",
        ),
        (
            "Was kostet Business?",
            "de",
            "Nein. Nichts verlässt Ihr Netzwerk.",
            "Nein. Nichts verlässt Ihr Netzwerk.",
        ),
        (
            "Was kostet Business?",
            "de",
            "Der Business-Plan kostet 49 Franken im Monat für bis zu 50 Knoten und antwortet in 2 Stunden.",
            "The Business plan costs 49 USD a month for up to 50 nodes and replies within 2 hours.",
        ),
        (
            "¿Cuánto cuesta?",
            "es",
            "Cuesta cincuenta dólares al mes.",
            "It costs fifty dollars a month.",
        ),
        (
            "いくらですか?",
            "ja",
            "月額49ドルです。",
            "It is 49 yen a month.",
        ),
    ],
)
def test_a_refused_translation_or_foreign_invented_amount_is_withdrawn(
    site: SiteIndex,
    question: str,
    language: str,
    answer: str,
    translated: str,
    tmp_path: Path,
) -> None:
    # tracker #3009, #3353
    class ForeignPrice(Foreign):
        def complete(self, system: str, user: str, tokens: int) -> str:
            return self.translated if system == service.CHECK_PROMPT else "What does Business cost?"

    assistant = service.Assistant(
        index=site,
        model=ForeignPrice(answer, translated),
        leads_file=tmp_path / "leads.jsonl",
    )
    events = list(assistant.answer(question, language))
    assert _text(events) == "" and _bare(events[-1]) == {"type": "done", "unknown": True}


def test_a_truncated_answer_or_late_translation_is_withdrawn(
    site: SiteIndex, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    # tracker #3357
    over_chars = ["The Business plan costs 5,000 USD a month. " + "word " * 800]
    assistant = service.Assistant(
        index=site, model=FakeModel(over_chars), leads_file=tmp_path / "leads.jsonl"
    )
    events = list(assistant.answer("What does Business cost?", "en"))
    assert _bare(events[-1]) == {"type": "done", "unknown": True}

    class CutAtTokens(FakeModel):
        def stream(self, system: str, user: str, tokens: int) -> Iterator[str | None]:
            yield "The Business plan costs 5,000 USD a month and includes unlimited"
            yield None

    assistant = service.Assistant(
        index=site, model=CutAtTokens([]), leads_file=tmp_path / "leads.jsonl"
    )
    events = list(assistant.answer("What does Business cost?", "en"))
    assert _text(events) == "" and _bare(events[-1]) == {"type": "done", "unknown": True}

    monkeypatch.setattr(service, "ANSWER_SECONDS", 0.05)

    class SlowCheck(Foreign):
        def complete(self, system: str, user: str, tokens: int) -> str:
            time.sleep(0.08)
            return (
                "The Business plan is 60,000 USD a year."
                if system == service.CHECK_PROMPT
                else "What does Business cost?"
            )

    assistant = service.Assistant(
        index=site,
        model=SlowCheck("Der Business-Tarif kostet 60.000 USD im Jahr.", ""),
        leads_file=tmp_path / "leads.jsonl",
    )
    events = list(assistant.answer("Was kostet der Business-Tarif?", "de"))
    assert events[0] == {"type": "wait"}
    assert _text(events) == "" and _bare(events[-1]) == {"type": "done", "unknown": True}


def test_an_airgap_claim_that_user_mcp_servers_are_blocked_is_refused(
    site: SiteIndex, tmp_path: Path
) -> None:
    # tracker #3344, #2948
    import claims

    false_mcp = (
        "No, an MCP server you added cannot access the internet when airgapped mode is enabled."
    )
    partial_airgap = (
        "The air gap switch gives every command the agent runs an empty network namespace. "
        "Only the model server is reached."
    )
    true_mcp = (
        "Yes. /airgapped on does not cover MCP servers you configured or commands you approve "
        "to run outside the sandbox, so your MCP server can still reach the internet."
    )
    assert claims.unsupported(false_mcp)
    assert claims.unsupported(partial_airgap)
    assert not claims.unsupported(true_mcp)

    events, assistant = _asked(
        site,
        tmp_path,
        "With airgapped on, can an MCP server I added still reach the internet?",
        false_mcp,
        true_mcp,
    )
    assert _text(events).split() == true_mcp.split()
    assert len(assistant.model.systems) == 2

    spanish_false = (
        "No, un servidor MCP que añadiste no puede acceder a internet cuando el modo aislado "
        "está activado."
    )
    assistant = service.Assistant(
        index=site,
        model=Foreign(spanish_false, false_mcp),
        leads_file=tmp_path / "leads.jsonl",
    )
    events = list(
        assistant.answer(
            "Con el modo aislado activado, ¿un servidor MCP que añadí puede acceder a internet?",
            "es",
        )
    )
    assert _text(events) == "" and _bare(events[-1]) == {"type": "done", "unknown": True}


def test_a_question_in_another_language_is_asked_and_answered_in_that_language(
    site: SiteIndex, tmp_path: Path
) -> None:
    # tracker #3351
    question = "Können wir den Business-Tarif monatlich bezahlen?"
    english_draft = "No, the Business plan is billed yearly at 60,000 USD a year."
    german_draft = "Nein, der Business-Tarif wird jährlich mit 60.000 USD pro Jahr abgerechnet."

    class Bilingual(Scripted):
        def complete(self, system: str, user: str, tokens: int) -> str:
            if system == service.CHECK_PROMPT:
                return english_draft
            return "Can we pay the Business plan monthly?"

        def stream(self, system: str, user: str, tokens: int) -> Iterator[str]:
            self.asked.append(user)
            yield from super().stream(system, user, tokens)

    model = Bilingual(english_draft, german_draft)
    assistant = service.Assistant(index=site, model=model, leads_file=tmp_path / "leads.jsonl")
    events = list(assistant.answer(question, "de"))
    assert model.asked[0] == question
    assert _text(events).split() == german_draft.split()

    both_english = Bilingual(english_draft, english_draft)
    assistant = service.Assistant(
        index=site, model=both_english, leads_file=tmp_path / "leads.jsonl"
    )
    events = list(assistant.answer(question, "de"))
    assert _text(events) == "" and _bare(events[-1]) == {"type": "done", "unknown": True}


@pytest.mark.parametrize(
    ("question", "expected"),
    [
        ("how fast is it on a DGX spark, tokens per sec?", ["54.6", "89.1", "ragon-serve"]),
        (
            "Does it run on a Mac mini with M5 Pro 64 GB, and how fast is it there?",
            ["63.9", "45.6", "ragon-serve"],
        ),
        (
            "can i check if my computer is good enough before installing anyting?",
            ["fit.sh | sh", "install nothing"],
        ),
        ("How much free disk space do I need?", ["Free disk (default model): 44 GB"]),
    ],
)
def test_speed_and_fit_questions_get_the_measured_figures_and_default_engine(
    site: SiteIndex, question: str, expected: list[str], tmp_path: Path
) -> None:
    # tracker #3347, #2948
    given = _sent_to_the_model(site, question, tmp_path)
    assert "shCopy" not in given
    for text in expected:
        assert text in given, text


def test_general_cost_and_contact_questions_get_the_price_passages_and_company_links(
    site: SiteIndex, tmp_path: Path
) -> None:
    # tracker #3355, #2948
    cost_given = _sent_to_the_model(site, "how much is ragon?", tmp_path)
    for text in ("5,000 USD", "60,000 USD", "free and open source"):
        assert text in cost_given, text

    contact_given = _sent_to_the_model(
        site, "How do I contact you to buy, and do you speak German?", tmp_path
    )
    assert "enterprise@dreamference.ai" in contact_given
    assert "We answer in English." in contact_given

    events, _ = _asked(
        site, tmp_path, "Do you offer a discount for schools or non-profits?", "NOANSWER"
    )
    assert events[-1]["unknown"] is True
    assert events[-1]["sources"][0]["url"].startswith("/en/companies/")


def test_port_8000_lost_phone_and_synonym_questions_get_accurate_texts(
    site: SiteIndex, tmp_path: Path
) -> None:
    # tracker #3006, #3019, #2948, #2943
    import amounts

    wifi_given = _sent_to_the_model(
        site, "Could someone else on our office wifi use my model?", tmp_path
    )
    assert "Unlike a DGX Spark node" not in wifi_given
    assert "by default also serves a request that brings no sign-in or key" in wifi_given

    for phone_q in (
        "Is it possible to kick off a lost phone from the network?",
        "My phone was misplaced, how do I unpair it?",
    ):
        phone_given = _sent_to_the_model(site, phone_q, tmp_path)
        for text in ("A lost or stolen phone", "ragon logout --all", "ragon-admin remote revoke"):
            assert text in phone_given, text

    audit_given = _sent_to_the_model(
        site, "How can I verify for myself that nothing is sent?", tmp_path
    )
    assert "ragon-admin audit egress" in audit_given
    assert "ragon audit egress" in audit_given

    code_given = _sent_to_the_model(site, "Does my source code get sent to the cloud?", tmp_path)
    assert "fragments of your context" in code_given

    for sso_q in (
        "Can our staff sign in with Microsoft Entra ID?",
        "Does Ragon work with Auth0 as our IdP?",
    ):
        sso_given = _sent_to_the_model(site, sso_q, tmp_path)
        assert "The web page still asks for a Ragon user name and password" in sso_given
        assert "Every browser signs in with the username and password" in sso_given

    assert (
        amounts.invented(
            "Your 3 nodes fit in Business.",
            "A node is a machine that serves the model. Up to 40 nodes.",
            "We have 3 Macs and 120 laptops.",
        )
        == []
    )
