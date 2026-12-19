"""`scripts/messenger_acceptance.py` and the messenger docs (spec KAKAO_WECHAT §11.2, KW11).

No phone, no network: a scripted tester answers the steps, and the docs are compared with the
sentence the bridge itself shows.
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))

import messenger_acceptance as acc  # noqa: E402


class Tester(acc.Console):
    """A tester who types what was scripted and records everything printed."""

    def __init__(self, answers: list[str]) -> None:
        self.answers = list(answers)
        self.log: list[str] = []

    def say(self, text: str) -> None:
        self.log.append(text)

    def ask(self, prompt: str) -> str:
        self.log.append(f"ASK {prompt}")
        return self.answers.pop(0) if self.answers else ""


GOOD = ["pong", "Approved.", "Declined."]


@pytest.mark.parametrize("adapter", ["kakao", "wechat", "wecom"])
def test_a_good_run_passes_every_step_and_prints_each_step_before_asking(adapter: str) -> None:
    tester = Tester(GOOD)
    result = acc.run(adapter, tester, lambda: "Bridge: running", now=lambda: "2026-12-07T10:00:00Z")
    assert result.passed and [r["step"] for r in result.results] == ["ping", "approve", "decline"]
    asks = [i for i, line in enumerate(tester.log) if line.startswith("ASK")]
    steps = [i for i, line in enumerate(tester.log) if line.startswith("\nStep ")]
    assert len(asks) == len(steps) == 3 and all(s < a for s, a in zip(steps, asks))
    assert acc.ADAPTERS[adapter]["name"] in tester.log[0]


def test_a_wrong_answer_fails_the_run_and_the_exit_code_says_so(tmp_path: Path) -> None:
    tester = Tester(["", "Approved.", "Declined."])
    assert acc.main(["--wechat", "--out", str(tmp_path), "--ragon", "/nonexistent/ragon"], console=tester) == 1
    report = json.loads(next(tmp_path.glob("*.json")).read_text())
    assert report["passed"] is False and report["steps"][0]["passed"] is False


def test_the_transcript_and_status_are_written_with_tokens_masked(tmp_path: Path) -> None:
    secret = "A" * 40
    result = acc.run("kakao", Tester(["pong " + secret, "Approved.", "declined"]), lambda: f"skill https://x.test/kakao/{secret}")
    json_path, md_path = acc.write(result, tmp_path)
    for path in (json_path, md_path):
        assert secret not in path.read_text() and "[masked]" in path.read_text()
    assert json.loads(json_path.read_text())["adapter"] == "kakao"
    assert "Verdict: passed" in md_path.read_text()


def test_each_adapter_tells_the_tester_how_to_answer_an_approval() -> None:
    kakao = " ".join(s.do for s in acc.steps_for("kakao"))
    wechat = " ".join(s.do for s in acc.steps_for("wechat"))
    assert "Approve" in kakao and "Decline" in kakao and "YES" in wechat and "NO" in wechat


def test_the_stand_in_mode_runs_the_adapters_conformance_test(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    ws = str(_export(tmp_path, '[workspace]\nmembers = ["ragon-chat"]\n'))
    calls: list[list[str]] = []

    class Done:
        returncode = 0

    monkeypatch.setattr(acc.subprocess, "run", lambda command, **kw: calls.append(command) or Done())
    assert acc.main(["--kakao", "--stand-in", "--workspace", ws], console=Tester([])) == 0
    assert acc.main(["--wechat", "--stand-in", "--workspace", ws], console=Tester([])) == 0
    assert acc.main(["--wecom", "--stand-in", "--workspace", ws], console=Tester([])) == 2
    assert [c[c.index("--test") + 1] for c in calls] == ["kakao", "wechat_ilink"]
    assert all(c[-1] == "the_acceptance_sequence_ping_pong_approve_then_decline" for c in calls)


def test_the_rust_stand_in_tests_exist_for_both_adapters() -> None:
    for test in ("kakao", "wechat_ilink"):
        text = (ROOT / "ragon-rs" / "chat" / "tests" / f"{test}.rs").read_text()
        assert "async fn the_acceptance_sequence_ping_pong_approve_then_decline" in text


def _sentence() -> str:
    source = (ROOT / "ragon-rs" / "chat" / "src" / "relay_client.rs").read_text()
    match = re.search(r'pub const SENTENCE: &str = "([^"]+)";', source)
    assert match
    return match.group(1)


def test_the_kakaotalk_page_carries_the_shared_relay_sentence_word_for_word() -> None:
    page = (ROOT / "docs" / "apps" / "messengers" / "kakaotalk.md").read_text()
    sentence = _sentence()
    assert sentence in page
    # It is its own paragraph, under a heading that names what the relay reads.
    assert f"\n\n{sentence}\n\n" in page and "## What the shared relay reads" in page
    # The spec's SR-3 quotes the same words, so the constant and the spec cannot drift apart.
    spec = (ROOT / "specs" / "DREAMFERENCE_RAGON_MESSENGERS_KAKAO_WECHAT.md").read_text()
    assert f'"{sentence}"' in spec


def test_the_new_pages_are_in_the_nav_and_the_overview_and_say_who_reads_the_messages() -> None:
    nav = (ROOT / "mkdocs.yml").read_text()
    overview = (ROOT / "docs" / "apps" / "messengers" / "overview.md").read_text()
    for name, reader in (("kakaotalk", "Kakao"), ("wechat", "Tencent"), ("wecom", "Tencent")):
        page = (ROOT / "docs" / "apps" / "messengers" / f"{name}.md").read_text()
        assert f"apps/messengers/{name}.md" in nav and f"]({name}.md)" in overview
        assert f"{reader} reads the messages" in page.replace("**", "")
        assert "Not in a release yet" in page


def test_the_docs_do_not_claim_the_new_messengers_for_a_release() -> None:
    for name in ("kakaotalk", "wechat", "wecom"):
        page = (ROOT / "docs" / "apps" / "messengers" / f"{name}.md").read_text()
        assert not re.search(r"\b0\.9\.\d+\b", page)


@pytest.mark.parametrize("reply", ["Disapproved.", "Approved?", "Approved. Declined.", "Approved. file1 file2", "Approved: denied", "Declined.", "Declined: no answer in time.", "Not approved", "I refuse", "", "   ", "ok", "file1 file2"])
def test_an_approval_step_fails_unless_the_reply_confirms_approval(reply: str) -> None:
    result = acc.run("kakao", Tester(["pong", reply, "Declined."]), lambda: "s", now=lambda: "2026-12-07T10:00:00Z")
    assert not result.passed
    assert [r["passed"] for r in result.results][:2] == [True, False]


def _export(tmp_path: Path, manifest: str) -> Path:
    ws = tmp_path / "codex-rs"
    ws.mkdir()
    (ws / "Cargo.toml").write_text(manifest)
    return ws


@pytest.mark.parametrize("reply", ["Approved.", " approved ", "Approved"])
def test_the_terminal_approved_reply_confirms(reply: str) -> None:
    assert acc.approved_outcome(reply)


def test_the_stand_in_mode_runs_cargo_in_the_export_workspace(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    ws = _export(tmp_path, '[workspace]\nmembers = ["ragon-chat"]\n')
    seen: list[object] = []

    class Done:
        returncode = 0

    monkeypatch.setattr(acc.subprocess, "run", lambda command, **kw: seen.append(kw.get("cwd")) or Done())
    assert acc.main(["--kakao", "--stand-in", "--workspace", str(ws)], console=Tester([])) == 0
    assert Path(str(seen[0])) == ws


@pytest.mark.parametrize("manifest", ['[package]\nname = "x"\nversion.workspace = true\n', '[workspace]\nmembers = ["core"]\n', '[workspace]\nmembers = []\n# chat\n', '[workspace]\nmembers = ["core"]\n[workspace.dependencies]\nragon-chat = { path = "chat" }\n', '[workspace]\nmembers = ["chat"]\nexclude = ["chat"]\n', '[workspace\nmembers = ["chat"', None])
def test_the_stand_in_refuses_a_directory_that_is_not_a_workspace_with_chat(monkeypatch: pytest.MonkeyPatch, tmp_path: Path, manifest: str | None) -> None:
    ws = _export(tmp_path, manifest) if manifest is not None else tmp_path / "missing"
    ran: list[object] = []
    monkeypatch.setattr(acc.subprocess, "run", lambda *a, **kw: ran.append(1))
    assert acc.main(["--kakao", "--stand-in", "--workspace", str(ws)], console=Tester([])) == 2
    assert not ran


def test_the_source_ragon_rs_is_not_a_workspace_root() -> None:
    assert acc.workspace_problem(ROOT / "ragon-rs") is not None
