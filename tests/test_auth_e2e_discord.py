"""The release gate's E11 harness (scripts/auth_e2e_discord.py), the bot that plays the phone.

Offline: a fake REST client and a fake Gateway feed the bridge's side; no network, no token.
"""

import importlib.util
import os
import re
import subprocess
import sys
from pathlib import Path
from types import ModuleType

import pytest

HARNESS = Path(__file__).resolve().parent.parent / "scripts" / "auth_e2e_discord.py"
IDS = {"guild": "100", "channel": "200", "bridge_bot": "300"}
PAIRING = (
    "Send this to your bot in a direct message in Discord within 10 minutes:\n\n"
    "    /pair K7Q-2MX\n\nThe code works once.\n"
)


def _module() -> ModuleType:
    spec = importlib.util.spec_from_file_location("auth_e2e_discord", HARNESS)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _setup(
    folder: Path,
    token: str = "tok",
    ids: str = '{"guild": "100", "channel": "200", "bridge_bot": "300"}',
) -> Path:
    folder.mkdir(mode=0o700, exist_ok=True)
    for name, text in (("discord-test-bot-token", token), ("discord-test.json", ids)):
        (folder / name).write_text(text + "\n", encoding="utf-8")
        (folder / name).chmod(0o600)
    return folder


def _harness(*args: str, secrets: Path, stdin: str = "") -> subprocess.CompletedProcess[str]:
    env = {**os.environ, "AUTH_E2E_DISCORD_SECRETS": str(secrets)}
    return subprocess.run(
        [sys.executable, "-I", str(HARNESS), *args],
        input=stdin,
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
        env=env,
    )


class FakeRest:
    def __init__(self) -> None:
        self.sent: list[tuple[str, str]] = []

    def send(self, channel: str, content: str) -> dict:
        self.sent.append((channel, content))
        return {}


def _bridge(
    content: str = "",
    components: list | None = None,
    message_id: str = "9",
    author: str = "300",
    channel: str = "200",
) -> dict:
    return {
        "id": message_id,
        "channel_id": channel,
        "author": {"id": author},
        "content": content,
        "components": components or [],
    }


BUTTONS = [
    {
        "type": 1,
        "components": [{"type": 2, "custom_id": "a:ab12:0"}, {"type": 2, "custom_id": "a:ab12:1"}],
    }
]
DONE = [{"type": 1, "components": [{"type": 2, "custom_id": "done:ab12", "disabled": True}]}]


class FakeGateway:
    """Replays dispatches in order to each wait(); a wait that sees nothing it accepts times out."""

    def __init__(self, events: list[tuple[str, dict]]) -> None:
        self.events = list(events)

    def wait(self, accept, seconds: float):
        while self.events:
            name, data = self.events.pop(0)
            found = accept(name, data)
            if found:
                return found
        raise TimeoutError


def _green() -> list[tuple[str, dict]]:
    return [
        ("MESSAGE_CREATE", _bridge("Paired to e2e-x on node. Send a message…")),
        ("MESSAGE_CREATE", _bridge("e11-cafe", author="999")),  # another bot: not the bridge
        ("MESSAGE_CREATE", _bridge("e11-cafe")),
        ("MESSAGE_CREATE", _bridge("Run this?", BUTTONS, message_id="42")),
        ("MESSAGE_UPDATE", _bridge("Run this?", DONE, message_id="41")),  # another approval
        ("MESSAGE_UPDATE", _bridge("Run this?", DONE, message_id="42")),
    ]


def test_a_green_run_pairs_answers_and_declines_one_approval() -> None:
    m = _module()
    rest = FakeRest()
    assert m.run(rest, FakeGateway(_green()), IDS, PAIRING, "cafe") == []
    sent = [content for _, content in rest.sent]
    assert all(channel == "200" for channel, _ in rest.sent)
    assert sent[0] == "<@300> /pair K7Q-2MX"
    assert "e11-cafe" in sent[1]
    assert sent[2] == "<@300> /night add e11-cafe phase 0 probe"
    # The last button is the decline: the approval round trip never approves the command.
    assert sent[3] == "<@300> a:ab12:1"


@pytest.mark.parametrize(
    ("cut", "failure"),
    [
        (0, "did not confirm the pairing"),
        (1, "no answer naming e11-cafe"),
        (3, "no approval asked"),
        (5, "did not close the approval"),
    ],
)
def test_each_missing_round_trip_fails_with_its_reason(cut: int, failure: str) -> None:
    m = _module()
    failures = m.run(FakeRest(), FakeGateway(_green()[:cut]), IDS, PAIRING, "cafe")
    assert len(failures) == 1 and failure in failures[0]


@pytest.mark.xfail(strict=True, reason="bug #6867: an error that quotes the word passes")
@pytest.mark.parametrize(
    "said",
    [
        "Ragon is not reachable right now: no answer for: Reply with only this word: e11-cafe",
        "The answer failed: refused",
        "Sure: e11-cafe",
    ],
)
def test_another_sentence_of_the_bridge_is_a_failure_at_once(said: str) -> None:
    """Tracker #6867: an error that quotes the question held the word, and passed."""
    m = _module()
    events = _green()
    events[2] = ("MESSAGE_CREATE", _bridge(said))
    gateway = FakeGateway(events)
    failures = m.run(FakeRest(), gateway, IDS, PAIRING, "cafe")
    assert len(failures) == 1 and "instead of e11-cafe" in failures[0]
    assert said not in failures[0]
    assert len(gateway.events) == 3, "it waited past the bridge's reply"


def test_the_status_line_and_a_growing_draft_are_not_the_answer() -> None:
    m = _module()
    events = _green()
    events[2:3] = [
        ("MESSAGE_UPDATE", _bridge("Paired to e2e-x on node. Send a message…")),
        ("MESSAGE_CREATE", _bridge("Working on it…")),
        ("MESSAGE_UPDATE", _bridge("Working on it… 5 s")),
        ("MESSAGE_UPDATE", _bridge("e11-c")),
        ("MESSAGE_UPDATE", _bridge("e11-cafe\n")),
    ]
    assert m.run(FakeRest(), FakeGateway(events), IDS, PAIRING, "cafe") == []


def _real_pairing_output(code: str) -> str:
    """What `ragon pair discord` prints, built from the format strings in ragon-rs/src/auth/commands.rs."""
    source = (HARNESS.parent.parent / "ragon-rs/src/auth/commands.rs").read_text()
    lines = re.findall(
        r'writeln!\(io\.out, "(Pairing code for \{kind\}[^"]*|Send it to the \{kind\}[^"]*)"',
        source,
    )
    assert len(lines) == 2, lines
    return (
        "\n".join(
            line.replace("{kind}", "discord").replace("{code}", code).replace("{minutes}", "10")
            for line in lines
        )
        + "\n"
    )


@pytest.mark.parametrize("code", ["ABC234", "K7Q-2MX"])
def test_the_code_is_read_from_the_real_ragon_pair_output(code: str) -> None:
    m = _module()
    rest = FakeRest()
    assert m.run(rest, FakeGateway([]), IDS, _real_pairing_output(code), "cafe")
    assert rest.sent[0][1] == f"<@300> /pair {code}"


def test_no_pairing_code_sends_nothing() -> None:
    m = _module()
    rest = FakeRest()
    assert (
        "no pairing code"
        in m.run(rest, FakeGateway(_green()), IDS, "accounts are off\n", "cafe")[0]
    )
    assert rest.sent == []


def test_messages_from_elsewhere_are_not_the_bridges() -> None:
    m = _module()
    assert m.from_bridge(IDS, "MESSAGE_CREATE", _bridge("x"))
    assert not m.from_bridge(IDS, "MESSAGE_CREATE", _bridge("x", channel="201"))
    assert not m.from_bridge(IDS, "MESSAGE_CREATE", _bridge("x", author="301"))
    assert not m.from_bridge(IDS, "TYPING_START", _bridge("x"))


def test_without_the_owner_step_check_exits_four(tmp_path: Path) -> None:
    done = _harness("--check", secrets=tmp_path / "none")
    assert done.returncode == 4 and "discord_gate_setup.sh" in done.stdout


def test_check_passes_once_set_up_and_never_prints_the_token(tmp_path: Path) -> None:
    secrets = _setup(tmp_path / "s", token="SECRET-TOKEN-VALUE")
    done = _harness("--check", secrets=secrets)
    assert done.returncode == 0
    assert "SECRET-TOKEN-VALUE" not in done.stdout + done.stderr


def test_a_readable_token_file_is_refused_without_printing_it(tmp_path: Path) -> None:
    from dreamference.node.service_key import set_windows_acl

    secrets = _setup(tmp_path / "s", token="SECRET-TOKEN-VALUE")
    (secrets / "discord-test-bot-token").chmod(0o640)
    set_windows_acl(secrets / "discord-test-bot-token", private=False)
    done = _harness("--check", secrets=secrets)
    assert done.returncode not in (0, 4) and "mode 600" in done.stderr
    assert "SECRET-TOKEN-VALUE" not in done.stdout + done.stderr


@pytest.mark.parametrize(
    "ids",
    [
        '{"guild": "100", "channel": "200"}',
        "not json",
        '{"guild": "x", "channel": "200", "bridge_bot": "300"}',
    ],
)
def test_incomplete_ids_are_not_set_up(tmp_path: Path, ids: str) -> None:
    m = _module()
    with pytest.raises(m.NotSetUp):
        m.load_setup(_setup(tmp_path / "s", ids=ids))


def test_rest_errors_name_the_path_and_never_the_token(monkeypatch: pytest.MonkeyPatch) -> None:
    m = _module()

    def refuse(request, timeout):
        raise m.urllib.error.HTTPError(request.full_url, 401, "Unauthorized", {}, None)

    monkeypatch.setattr(m.urllib.request, "urlopen", refuse)
    with pytest.raises(RuntimeError) as err:
        m.Rest("SECRET-TOKEN-VALUE").send("200", "hi")
    assert "401" in str(err.value) and "/channels/200/messages" in str(err.value)
    assert "SECRET-TOKEN-VALUE" not in str(err.value)
    assert err.value.__cause__ is None and err.value.__suppress_context__


def test_the_harness_compiles_under_isolated_python() -> None:
    import py_compile

    py_compile.compile(str(HARNESS), doraise=True)
