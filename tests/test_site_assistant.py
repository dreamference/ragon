"""The "Ask Ragon" panel's build switch and the local answering service (docs/dev/site-assistant.md)."""

from __future__ import annotations

import http.client
import importlib.util
import json
import sys
import threading
from collections.abc import Iterator
from pathlib import Path
from types import ModuleType
from typing import Any

import pytest

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts" / "site_assistant"))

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


BUILDER = _builder().WebsiteBuilder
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

    def alive(self) -> bool:
        return True

    def complete(self, system: str, user: str, tokens: int) -> str:
        return "How do I install Ragon?"

    def stream(self, system: str, user: str, tokens: int) -> Iterator[str]:
        self.asked.append(user)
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
    assert events == [{"type": "done", "unknown": True}]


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
    assert events[-1] == {"type": "done", "unknown": True}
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


def test_public_plan_index_uses_published_company_figures() -> None:
    passages = SiteIndex.from_repository(ROOT).passages
    text = "\n".join(p.text for p in passages)
    assert "[[companies_" not in text
    plans = "\n".join(p.text for p in passages if "/companies/" in p.url)
    for fact in ("5,000 USD", "60,000 USD", "10,000 USD", "120,000 USD", "40 nodes"):
        assert fact in plans


@pytest.mark.parametrize(
    "reply", ["Answer: ???", "yes [1]\nno", "Answer: I am not sure.", "yes [1]"]
)
def test_final_check_controls_release_of_plan_text(tmp_path: Path, reply: str) -> None:
    class PlanModel:
        def complete(self, system: str, user: str, tokens: int, seconds: float = 25) -> str:
            if user.startswith("PASSAGE ["):
                return reply
            if user == question:
                return f"en: {question}"
            return "1"

        def stream(self, system: str, user: str, tokens: int) -> Iterator[str]:
            yield "The Enterprise plan costs 49 USD."

    question = "Who sees my searches about Enterprise plans?"
    plan = Passage("Enterprise plans", "/companies/", "Enterprise starts from 10,000 USD a month.")
    assistant = service.Assistant(
        SiteIndex([plan, *INDEX.passages]), PlanModel(), tmp_path / "leads"
    )
    events = list(assistant.answer(question, "en"))
    if reply == "yes [1]":
        assert plan.text in _text(events)
        assert "49 USD" not in _text(events)
    else:
        assert _text(events) == ""
        assert events[-1].get("unknown") is True
