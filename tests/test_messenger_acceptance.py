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


GOOD = ["pong", "Approved. file1 file2", "y", "Declined.", "y"]


@pytest.mark.parametrize("adapter", ["kakao", "wechat", "wecom"])
def test_a_good_run_passes_every_step_and_prints_each_step_before_asking(adapter: str) -> None:
    tester = Tester(GOOD)
    result = acc.run(adapter, tester, lambda: "Bridge: running", now=lambda: "2026-12-07T10:00:00Z")
    assert result.passed and [r["step"] for r in result.results] == ["ping", "approve", "decline"]
    asks = [i for i, line in enumerate(tester.log) if line.startswith("ASK > ")]
    steps = [i for i, line in enumerate(tester.log) if line.startswith("\nStep ")]
    assert len(asks) == len(steps) == 3 and all(s < a for s, a in zip(steps, asks, strict=True))
    assert acc.ADAPTERS[adapter]["name"] in tester.log[0]


def test_a_wrong_answer_fails_the_run_and_the_exit_code_says_so(tmp_path: Path) -> None:
    tester = Tester(["", "Approved.", "y", "Declined.", "y"])
    assert (
        acc.main(
            ["--wechat", "--out", str(tmp_path), "--ragon", "/nonexistent/ragon"], console=tester
        )
        == 1
    )
    report = json.loads(next(tmp_path.glob("*.json")).read_text())
    assert report["passed"] is False and report["steps"][0]["passed"] is False


def test_the_transcript_and_status_are_written_with_tokens_masked(tmp_path: Path) -> None:
    secret = "A" * 40
    result = acc.run(
        "kakao",
        Tester(["pong " + secret, "ok", "y", "declined", "y"]),
        lambda: f"skill https://x.test/kakao/{secret}",
    )
    json_path, md_path = acc.write(result, tmp_path)
    for path in (json_path, md_path):
        assert secret not in path.read_text() and "[masked]" in path.read_text()
    assert json.loads(json_path.read_text())["adapter"] == "kakao"
    assert "Verdict: passed" in md_path.read_text()


def test_a_refused_approval_fails_even_with_text_and_a_good_ping_and_decline() -> None:
    result = acc.run(
        "kakao", Tester(["pong", "Approval timed out.", "n", "Declined.", "y"]), lambda: ""
    )
    assert [r["passed"] for r in result.results] == [True, False, True] and not result.passed


def test_unclear_confirmation_fails_closed() -> None:
    for answer in ("", "maybe", "n"):
        assert not acc.run(
            "wechat", Tester(["pong", "listing", answer, "Declined.", "y"]), lambda: ""
        ).passed
        assert not acc.run(
            "wechat", Tester(["pong", "listing", "y", "Declined.", answer]), lambda: ""
        ).passed


@pytest.mark.parametrize("text", ["거부되었습니다.", "已拒绝。", "Declined."])
def test_the_decline_step_passes_on_an_explicit_confirmation_in_any_language(text: str) -> None:
    result = acc.run("wecom", Tester(["pong", "ok", "y", text, "y"]), lambda: "")
    assert result.passed and result.results[2]["confirmed"] is True


def test_a_decline_the_tester_does_not_confirm_fails_whatever_the_text_says() -> None:
    result = acc.run("kakao", Tester(["pong", "ok", "y", "Declined.", "n"]), lambda: "")
    assert not result.passed and result.results[2]["confirmed"] is False


def test_each_adapter_tells_the_tester_how_to_answer_an_approval() -> None:
    kakao = " ".join(s.do for s in acc.steps_for("kakao"))
    wechat = " ".join(s.do for s in acc.steps_for("wechat"))
    assert "Approve" in kakao and "Decline" in kakao and "YES" in wechat and "NO" in wechat


def _export(root: Path) -> Path:
    workspace = root / "codex-rs"
    (workspace / "ragon" / "chat").mkdir(parents=True)
    (workspace / "Cargo.toml").write_text("[workspace]\n")
    (workspace / "ragon" / "chat" / "Cargo.toml").write_text("[package]\n")
    return workspace


def test_the_stand_in_mode_runs_the_adapters_conformance_test_in_the_export(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    calls: list[list[str]] = []
    cwds: list[object] = []

    class Done:
        returncode = 0
        stdout = f"running 1 test\ntest {acc.CASE} ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored\n"
        stderr = ""

    monkeypatch.setattr(
        acc.subprocess,
        "run",
        lambda command, **kw: calls.append(command) or cwds.append(kw.get("cwd")) or Done(),
    )
    workspace = _export(tmp_path)
    # The documented entry point: run from the repository root, which has no Cargo.toml.
    monkeypatch.chdir(ROOT)
    assert not (ROOT / "Cargo.toml").exists()
    monkeypatch.setenv(acc.EXPORT_ENV, str(workspace))
    assert acc.main(["--kakao", "--stand-in"], console=Tester([])) == 0
    assert acc.main(["--wechat", "--stand-in"], console=Tester([])) == 0
    assert acc.main(["--wecom", "--stand-in"], console=Tester([])) == 2
    assert cwds == [workspace, workspace]
    assert [c[c.index("--test") + 1] for c in calls] == ["kakao", "wechat_ilink"]
    assert all(c[-1] == "the_acceptance_sequence_ping_pong_approve_then_decline" for c in calls)


@pytest.mark.parametrize(
    "stdout",
    [
        "running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out\n",
        "",
        f"test {acc.CASE} ... ignored\n\ntest result: ok. 0 passed; 0 failed; 1 ignored\n",
        f"test other_{acc.CASE} ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored\n",
    ],
)
def test_a_zero_exit_without_the_case_reported_as_passed_fails_through_the_cli(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, stdout: str
) -> None:
    class Done:
        returncode = 0
        stderr = ""

    Done.stdout = stdout
    monkeypatch.setattr(acc.subprocess, "run", lambda command, **kw: Done())
    monkeypatch.setenv(acc.EXPORT_ENV, str(_export(tmp_path)))
    tester = Tester([])
    assert acc.main(["--kakao", "--stand-in"], console=tester) == 1
    assert "did not report" in " ".join(tester.log)


def test_a_real_zero_match_subprocess_exits_zero_but_the_cli_refuses(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    bindir = tmp_path / "bin"
    bindir.mkdir()
    fake = bindir / "cargo"
    fake.write_text(
        "#!/bin/sh\necho 'running 0 tests'\n"
        "echo 'test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out'\nexit 0\n"
    )
    fake.chmod(0o755)
    monkeypatch.setenv("PATH", f"{bindir}:/usr/bin:/bin")
    monkeypatch.setenv(acc.EXPORT_ENV, str(_export(tmp_path)))
    assert acc.main(["--wechat", "--stand-in"], console=Tester([])) == 1


def test_a_failing_cargo_keeps_its_own_exit_code(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    class Done:
        returncode = 101
        stdout = ""
        stderr = "error"

    monkeypatch.setattr(acc.subprocess, "run", lambda command, **kw: Done())
    monkeypatch.setenv(acc.EXPORT_ENV, str(_export(tmp_path)))
    assert acc.main(["--kakao", "--stand-in"], console=Tester([])) == 101


def test_the_stand_in_mode_refuses_without_the_export_instead_of_running_cargo_anywhere(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    ran: list[object] = []
    monkeypatch.setattr(acc.subprocess, "run", lambda *a, **k: ran.append(a))
    monkeypatch.delenv(acc.EXPORT_ENV, raising=False)
    monkeypatch.setattr(acc, "DEFAULT_EXPORT", tmp_path / "missing")
    tester = Tester([])
    assert acc.main(["--kakao", "--stand-in"], console=tester) == 2 and not ran
    assert "ragon-admin codex build" in " ".join(tester.log)
    bare = tmp_path / "bare"
    bare.mkdir()
    (bare / "Cargo.toml").write_text("[workspace]\n")  # a workspace without the chat crate
    assert (
        acc.main(["--kakao", "--stand-in", "--workspace", str(bare)], console=Tester([])) == 2
        and not ran
    )
    assert acc.resolve_workspace(str(_export(tmp_path / "ok"))) is not None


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
