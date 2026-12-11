"""Docs for messenger groups (GR10) and remote sessions (RS15): the words the specs require."""

import re
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
GROUPS = (ROOT / "docs/apps/messengers/groups.md").read_text()
SIGNAL = (ROOT / "docs/apps/messengers/signal.md").read_text()
REMOTE = (ROOT / "docs/nodes/remote-sessions.md").read_text()
GROUPS_SPEC = (ROOT / "specs/DREAMFERENCE_RAGON_MESSENGER_GROUPS.md").read_text()
WEB_SPEC = (ROOT / "specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md").read_text()
MKDOCS = (ROOT / "mkdocs.yml").read_text()
LEAKS = re.compile(r"/home/|\b\d{1,3}(\.\d{1,3}){3}\b|\.local\b|puffin", re.I)


def _flat(text):
    return " ".join(text.replace("**", "").split())


def _signal_risk_bullets():
    block = GROUPS_SPEC.split("### 6.1 Risk the owner accepted", 1)[1].split("- **GR-S1.**", 1)[0]
    bullets = [b.strip() for b in re.findall(r"^- (.+)$", block, re.M)]
    assert len(bullets) == 3
    return bullets


def test_signal_page_carries_the_three_risk_points_word_for_word():
    flat = _flat(SIGNAL)
    for b in _signal_risk_bullets():
        # the third point cites a spec id; compare the text before it
        assert _flat(b.split("; GR-9's")[0]) in flat


def test_signal_page_names_the_confirmation_prompt():
    assert "ragon chat signal group allow" in SIGNAL and "asks for confirmation" in SIGNAL


def test_remote_sessions_page_carries_the_public_web_risk_sentence():
    para = WEB_SPEC.split("### 7.1 Risk the owner accepted", 1)[1].strip().split("\n", 1)[0]
    sentence = para.split(" The ", 1)[0]
    assert sentence.startswith("With password-only sign-in")
    assert _flat(sentence) in _flat(REMOTE)


def test_groups_page_has_roles_warning_and_every_messenger():
    for word in ("Owner", "Named member", "Anyone else", "answers only", "warning", "typed `yes`"):
        assert word in GROUPS
    for m in ("Telegram", "Discord", "Matrix", "Signal", "WeCom", "WeChat", "KakaoTalk"):
        assert m in GROUPS


@pytest.mark.parametrize(
    "disclosure",
    [
        "Every member of the group can read the bot's answers.",
        "Signal group messages are end-to-end encrypted. The Signal service cannot read them.",
        "Your linked device can read every message in every Signal group you belong to.",
        "Telegram can read messages in its cloud groups.",
        "Discord can read messages in its server channels.",
        "Your Matrix homeserver on the node can read messages in the bridge's rooms.",
        "Tencent can read messages in WeCom internal groups.",
        "Ragon does not answer in WeChat or KakaoTalk groups.",
    ],
)
def test_group_allow_warning_explains_who_can_read(disclosure):
    setup = GROUPS.split("## Allowing a group", 1)[1].split("\n## ", 1)[0]
    warning = setup.split("!!! warning", 1)[1]
    assert disclosure in _flat(warning)


def test_groups_page_does_not_claim_every_provider_can_read_group_messages():
    blanket_claim = (
        r"\b(?:each|every) messenger's (?:own )?(?:vendor|provider) can (?:also )?read\b"
    )
    assert not re.search(blanket_claim, _flat(GROUPS), re.IGNORECASE)


def test_group_allow_explains_who_can_start_tasks_with_and_without_a_folder():
    setup = _flat(GROUPS.split("## Allowing a group", 1)[1].split("\n## ", 1)[0])
    assert "When you allow the group, you can bind it to one folder or repository" in setup
    assert "The owner and named members can start tasks in that folder." in setup
    assert (
        "Without a bound folder, everyone gets answers only, including the owner and named members."
        in setup
    )


def test_docs_do_not_claim_the_features_in_0910():
    for text in (GROUPS, REMOTE):
        assert "Planned for 0.9.11, not in 0.9.10" in text
    assert "Planned for 0.9.11, not in 0.9.10" in SIGNAL


def test_pages_are_in_the_nav_and_leak_nothing():
    assert "apps/messengers/groups.md" in MKDOCS and "nodes/remote-sessions.md" in MKDOCS
    for text in (GROUPS, REMOTE):
        assert not LEAKS.search(text)
