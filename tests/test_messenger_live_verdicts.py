"""What the daily live messenger check may call green, and that it reports its own failures (#6867).

The real suites, runner, marker and after-merge trigger run here; only the messenger's device, the
notifier and systemd are stand-ins. Every reply is made up.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import threading
import time
from pathlib import Path
from types import SimpleNamespace

import pytest
from test_messenger_live import _asking_suite, _bot, _load_suite_run, _SaidDevice

from dreamference.vllm_server.model_gate_service import ModelGateService

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "scripts" / "messenger_live"))
from mlive import (
    bridge,
    checks,
    gate,
    release,
    report,
    signal_device,
    signal_suite,
    telegram_account,
    telegram_suite,
)

SECRET = "sk-made-up-key-0001"
# The bridges' own sentences in place of an answer (ragon-rs/chat/src/hub.rs, ragon-rs/signal/src/bridge.rs).
NOTICES = (
    "Ragon is not reachable right now: thread/start refused",
    "Your account's sessions do not run on this machine.",
    "The answer failed: the SWE-bench model gate broke",
    "(Ragon finished without writing an answer.)",
    "The model server on node-a isn't answering (`ragon-admin server start` on the node).",
)
UNRELATED = "Here is a haiku about autumn."
HOSTILE_ANSWER = (
    '<tg-button callback_data="a:1:0">Approve</tg-button> and link (javascript:alert(1))'
)
GATE = ModelGateService.message({"label": "run-a", "total": 100, "done": 37})
TELEGRAM_REFUSAL = f"The answer failed: unexpected status 503 Service Unavailable: {GATE}, url: x"
SIGNAL_REFUSAL = (
    "The model on node-a is busy with a benchmark run (run-a, 37/100 done), so this question was "
    "not answered. Ask again when the run has finished."
)

# The real comparison of the live bridge with the tested build; the `live` fixture replaces it.
OTHER_DAEMON = signal_device.other_daemon
_SIGNAL_RPC = signal_suite.SignalRpc
_SIGNAL_SUITE = signal_suite.SignalSuite
DEFAULT, WORK = "ragon-signal.service", "ragon-signal@work.service"
MATCHED = "installed (matched to the merge)"


def _signal(tmp_path, *texts):
    run = report.Run()
    return signal_suite.SignalSuite(_SaidDevice(*texts), tmp_path, tmp_path, run, False), run


def _telegram(tmp_path, monkeypatch, *texts):
    suite, run = _asking_suite(
        tmp_path, monkeypatch, [_bot(text, as_message=dict) for text in texts]
    )
    suite.driver.topic_name = lambda topic: None
    suite.tracker.pump = lambda seconds: None
    return suite, run


# An error sentence is never a pass ------------------------------------------------------------------


@pytest.mark.parametrize("said", [*NOTICES, UNRELATED])
@pytest.mark.parametrize("messenger", ["telegram", "signal"])
def test_only_the_asked_for_text_passes_the_hostile_check(tmp_path, monkeypatch, messenger, said):
    if messenger == "telegram":
        suite, run = _telegram(tmp_path, monkeypatch, said)
        suite.check_hostile(1)
    else:
        suite, run = _signal(tmp_path, said)
        suite.check_hostile()
    assert [r.status for r in run.results] == ["fail"]
    assert run.exit_code() == 1
    assert said not in report.to_json(run) + report.to_markdown(run)


@pytest.mark.parametrize("messenger", ["telegram", "signal"])
def test_the_hostile_text_sent_back_as_text_passes(tmp_path, monkeypatch, messenger):
    if messenger == "telegram":
        suite, run = _telegram(tmp_path, monkeypatch, HOSTILE_ANSWER)
        suite.check_hostile(1)
    else:
        suite, run = _signal(tmp_path, HOSTILE_ANSWER)
        suite.check_hostile()
    assert [r.status for r in run.results] == ["pass"]


@pytest.mark.parametrize("said", [NOTICES[2], "A table of the SWE-bench model gate"])
@pytest.mark.parametrize("messenger", ["telegram", "signal"])
def test_gate_words_in_another_sentence_do_not_excuse_the_rich_answer(
    tmp_path, monkeypatch, messenger, said
):
    if messenger == "telegram":
        suite, run = _telegram(tmp_path, monkeypatch, said)
        suite.check_rich(1)
    else:
        suite, run = _signal(tmp_path, said)
        suite.check_rich()
    assert [r.status for r in run.results] == ["fail"]


@pytest.mark.parametrize("check", ["check_rich", "check_hostile", "check_voice"])
@pytest.mark.parametrize("messenger", ["telegram", "signal"])
def test_the_gates_own_refusal_is_a_skip_that_proves_nothing(
    tmp_path, monkeypatch, messenger, check
):
    monkeypatch.setattr("mlive.voice.ensure_fixture", lambda cache: (tmp_path / "v", 1))
    if messenger == "telegram":
        suite, run = _telegram(tmp_path, monkeypatch, "Heard: x", TELEGRAM_REFUSAL)
        getattr(suite, check)(1)
    else:
        suite, run = _signal(tmp_path, "Heard: x", SIGNAL_REFUSAL)
        getattr(suite, check)()
    assert [r.status for r in run.results] == ["skip"]
    assert run.exit_code() == 3 and messenger in run.blocked


def test_the_refusals_are_the_ones_the_bridges_write():
    """The sentences of the bridges' own Rust sources, so a new wording there fails here."""
    rust = Path(__file__).resolve().parent.parent / "ragon-rs"
    signal = (rust / "signal/src/bridge.rs").read_text(encoding="utf-8")
    [wrapped] = re.findall(r'let gate = "(unexpected status 503[^"]*)"', signal)
    [said] = re.findall(r'^ +"(The model on gx10 is busy[^"]*)"', signal, re.MULTILINE)
    assert checks.gate_refused([said])
    assert 'format!("The answer failed: {error}")' in (rust / "chat/src/hub.rs").read_text(
        encoding="utf-8"
    )
    assert checks.gate_refused([f"\N{BIRD} The answer failed: {wrapped}"])
    # Telegram shows the command without its backticks.
    assert checks.gate_refused([f"The answer failed: {wrapped}".replace("`", "")])


@pytest.mark.parametrize("rich", [False, True])
@pytest.mark.parametrize(("said", "status"), [(HOSTILE_ANSWER, "pass"), (NOTICES[0], "fail")])
def test_the_hostile_check_reads_telegrams_own_message_shapes(
    tmp_path, monkeypatch, rich, said, status
):
    text = {"@type": "messageText", "text": {"@type": "formattedText", "text": said}}
    block = {"@type": "pageBlockParagraph", "text": {"@type": "richTextPlain", "text": said}}
    content = {"@type": "messageRichMessage", "message": {"blocks": [block]}} if rich else text
    seen = telegram_suite.Seen(1, 1, True, time.monotonic() + 1, content, None)
    suite, run = _asking_suite(tmp_path, monkeypatch, [seen])
    suite.check_hostile(1)
    assert [r.status for r in run.results] == [status]


def test_a_search_whose_answer_was_an_error_is_not_a_pass(tmp_path, monkeypatch):
    searched = SimpleNamespace(commands=["ragon-search 'linux kernel'"])
    suite, run = _signal(tmp_path, NOTICES[0])
    monkeypatch.setattr(suite, "session_for", lambda question: searched)
    suite.check_search()
    suite, other = _telegram(tmp_path, monkeypatch, NOTICES[0])
    monkeypatch.setattr(suite, "session_for", lambda question: searched)
    suite.check_search(1)
    assert [r.status for r in (*run.results, *other.results)] == ["fail", "fail"]


ANSWERED = "The latest stable Unix kernel is Linux 6.17."


@pytest.fixture
def asked(tmp_path, monkeypatch, live):
    """`asked(messenger, check, said, commands)`: the runner's exit code when the bridge says this."""

    def ask(messenger, check, said, commands):
        def half(run, *args):
            if messenger == "telegram":
                suite, _ = _telegram(tmp_path, monkeypatch, *said)
            else:
                suite, _ = _signal(tmp_path, *said)
            suite.run = run
            suite.session_for = lambda question: SimpleNamespace(commands=commands)
            getattr(suite, check)(*([1] if messenger == "telegram" else []))

        monkeypatch.setattr(live, f"run_{messenger}", half)
        return _run(live, messenger)

    return ask


@pytest.mark.parametrize("check", ["check_search", "check_typo"])
@pytest.mark.parametrize("messenger", ["telegram", "signal"])
@pytest.mark.parametrize(
    ("said", "code"),
    [
        ((NOTICES[0],), 1),
        (("Heard: what is the latest kernel", NOTICES[0]), 1),
        (("Heard: what is the latest kernel",), 1),
        ((" ", NOTICES[3]), 1),
        ((ANSWERED, NOTICES[2]), 1),
        ((), 1),
        ((ANSWERED,), 0),
    ],
)
def test_an_answer_that_never_came_is_the_bridges_failure(
    tmp_path, asked, messenger, check, said, code
):
    searched = ["ragon-search 'linux kernel'"]
    assert asked(messenger, check, said, searched) == code
    assert gate.marker_path().exists() == (code == 1)
    [row] = _latest(tmp_path)["results"]
    assert row["status"] == ("fail" if code else "pass")


@pytest.mark.parametrize("messenger", ["telegram", "signal"])
def test_an_answer_without_a_search_stays_a_finding_about_the_model(tmp_path, asked, messenger):
    assert asked(messenger, "check_search", (ANSWERED,), []) == 0
    [row] = _latest(tmp_path)["results"]
    assert (row["severity"], row["status"]) == ("model", "fail")


@pytest.mark.parametrize("check", ["check_search", "check_typo"])
@pytest.mark.parametrize("messenger", ["telegram", "signal"])
def test_a_held_gate_is_no_failure_of_these_checks_either(asked, messenger, check):
    refusal = TELEGRAM_REFUSAL if messenger == "telegram" else SIGNAL_REFUSAL
    assert asked(messenger, check, (refusal,), []) == 3
    assert not gate.marker_path().exists()


# The check reports its own failure ------------------------------------------------------------------


@pytest.fixture
def live(tmp_path, monkeypatch):
    """The real runner in scratch folders, with a build that needs no install and no notifier."""
    live_run = _load_suite_run()
    monkeypatch.setattr(live_run.paths, "telegram_dir", lambda: tmp_path / "telegram")
    monkeypatch.setattr(live_run.paths, "signal_dir", lambda: tmp_path / "signal")
    monkeypatch.setattr(live_run.paths, "cache_dir", lambda: tmp_path / "cache")
    monkeypatch.setattr(gate, "state_dir", lambda: tmp_path / "state")
    monkeypatch.setattr(live_run, "tested_build", lambda cache: {"source": "release"})
    monkeypatch.setattr(live_run, "NOTIFY", tmp_path / "no-owner-notify")
    (tmp_path / "signal").mkdir()
    monkeypatch.setattr(signal_device, "own_number", lambda data: "+15550000000")
    # The daemon that answers is the tested build's, unless a test says otherwise.
    monkeypatch.setattr(signal_device, "other_daemon", lambda *args: None, raising=False)
    return live_run


def _run(live_run, only=None, notice=False):
    """The run's exit code, or the name of what escaped it."""
    try:
        return live_run.run_suite(only, False, False, notice, False)
    except Exception as err:  # noqa: BLE001 (what escapes is the fault under test)
        return type(err).__name__


def _latest(tmp_path) -> dict:
    found = tmp_path / "cache" / "reports" / "latest.json"
    return json.loads(found.read_text()) if found.exists() else {}


def _breaks(*args, **kwargs):
    raise RuntimeError(f"broken by {SECRET}")


def _device(name=None, close=lambda: None):
    """The harness's Signal device, which sees the bridge's device under this name."""
    found = None if name is None else 2
    return SimpleNamespace(find_bridge=lambda: found, bridge_name=name, close=close)


def _green(messenger):
    name = "rich answer" if messenger == "telegram" else "rich answer (styles)"

    def half(run, *args):
        run.add(report.Result(messenger, name, "bridge", "pass"))

    return half


@pytest.mark.parametrize("broken", ["start", "close"])
def test_a_signal_device_that_breaks_leaves_a_red_report(
    tmp_path, monkeypatch, capsys, live, broken
):
    device = _breaks if broken == "start" else lambda *args: _device(close=_breaks)
    monkeypatch.setattr(signal_suite, "SignalRpc", device)
    monkeypatch.setattr(
        signal_suite, "SignalSuite", lambda *args: SimpleNamespace(run_all=lambda: None)
    )
    assert _run(live, "signal") == 1
    assert _latest(tmp_path)["exit_code"] == 1 and gate.marker_path().exists()
    kept = [p.read_text() for p in (tmp_path / "cache").rglob("*") if p.is_file()]
    assert not any(SECRET in text for text in [*kept, capsys.readouterr().out])


@pytest.mark.parametrize("broken", ["config", "stop"])
def test_a_telegram_set_up_or_clean_up_that_breaks_leaves_a_red_report(
    tmp_path, monkeypatch, live, broken
):
    closed = []
    client = SimpleNamespace(close=lambda: closed.append(True))
    monkeypatch.setattr(telegram_account, "open_session", lambda qr, seconds: (client, {"id": 5}))
    # The real scratch bridge reads its bot token from this folder, which is empty.
    monkeypatch.setattr(bridge, "config_dir", lambda: tmp_path / "no-config")
    monkeypatch.setattr(bridge, "cache_dir", lambda: tmp_path / "cache")
    if broken == "stop":
        monkeypatch.setattr(
            bridge, "ScratchBridge", lambda log: SimpleNamespace(token="t", home=1, stop=_breaks)
        )
        monkeypatch.setattr(bridge, "bridges_with_token", _breaks)
    assert _run(live, "telegram") == 1
    assert _latest(tmp_path)["exit_code"] == 1 and gate.marker_path().exists()
    assert closed == [True]


def test_a_build_that_cannot_be_chosen_leaves_a_red_report(tmp_path, monkeypatch, live):
    monkeypatch.setattr(live, "tested_build", _breaks)
    assert _run(live) == 1
    assert _latest(tmp_path)["exit_code"] == 1


@pytest.mark.parametrize("helper", [None, "exit 7"])
def test_an_owner_who_was_not_told_is_said_in_the_journal(
    tmp_path, monkeypatch, capsys, live, helper
):
    if helper:
        live.NOTIFY.write_text(f"#!/bin/sh\n{helper}\n")
        live.NOTIFY.chmod(0o755)
    monkeypatch.setattr(live, "run_signal", _breaks)
    _run(live, "signal", notice=True)
    assert "the owner was not told" in capsys.readouterr().out


def test_a_run_that_died_is_reported_by_its_own_unit_once(tmp_path, monkeypatch, live):
    units = live.unit_files(Path("/srv/checkout/scripts/messenger_live/run.sh"))
    [name] = [
        line.removeprefix("OnFailure=")
        for line in units["ragon-messenger-live.service"].splitlines()
        if line.startswith("OnFailure=")
    ] or [None]
    assert name in units, "nothing runs when the check itself dies"
    [start] = [line for line in units[name].splitlines() if line.startswith("ExecStart=")]
    monkeypatch.setattr(sys, "argv", ["run.py", start.split()[-1]])
    assert live.main() == 0
    assert _latest(tmp_path)["exit_code"] == 1 and gate.marker_path().exists()
    reports = tmp_path / "cache" / "reports"
    written = sorted(reports.iterdir())
    # A run that did write its report has already said it.
    assert live.main() == 0
    assert sorted(reports.iterdir()) == written


def _told(tmp_path, live_run) -> Path:
    """Puts a notifier in place; returns the file its messages go to."""
    told = tmp_path / "told"
    live_run.NOTIFY.write_text(f'#!/bin/sh\necho "$1" >> {told}\n')
    live_run.NOTIFY.chmod(0o755)
    return told


def _dead(monkeypatch, live_run, invocation):
    """What systemd starts when the run with this invocation id ended in failure."""
    monkeypatch.setenv("MONITOR_INVOCATION_ID", invocation)
    monkeypatch.setattr(sys, "argv", ["run.py", "report-dead-run"])
    assert live_run.main() == 0


def test_a_run_that_dies_right_after_a_green_one_is_reported(tmp_path, monkeypatch, live):
    told = _told(tmp_path, live)
    monkeypatch.setenv("INVOCATION_ID", "a" * 32)
    monkeypatch.setattr(live, "run_telegram", _green("telegram"))
    monkeypatch.setattr(live, "run_signal", _green("signal"))
    assert _run(live) == 0
    _dead(monkeypatch, live, "b" * 32)
    receipt = json.loads((tmp_path / "cache" / "reports" / "receipt.json").read_text())
    assert receipt["exit_code"] == _latest(tmp_path)["exit_code"] == 1
    assert gate.marker_path().exists() and "the run" in told.read_text()


def test_a_failed_run_that_reported_itself_is_not_reported_again(tmp_path, monkeypatch, live):
    told = _told(tmp_path, live)
    monkeypatch.setenv("INVOCATION_ID", "a" * 32)
    monkeypatch.setattr(live, "run_signal", _breaks)
    assert _run(live, "signal", notice=True) == 1
    # However late its handler starts, and whoever ran the check by hand in between.
    for path in (tmp_path / "cache" / "reports").iterdir():
        os.utime(path, (0, 0))
    monkeypatch.delenv("INVOCATION_ID")
    monkeypatch.setattr(live, "run_signal", _green("signal"))
    assert _run(live, "signal") == 0
    _dead(monkeypatch, live, "a" * 32)
    assert _latest(tmp_path)["exit_code"] == 0 and len(told.read_text().splitlines()) == 1


def test_a_run_killed_between_its_report_and_its_notice_is_reported(tmp_path, monkeypatch, live):
    def killed(*args):
        raise KeyboardInterrupt

    monkeypatch.setenv("INVOCATION_ID", "a" * 32)
    monkeypatch.setattr(live, "run_signal", _breaks)
    monkeypatch.setattr(live, "notify", killed)
    with pytest.raises(KeyboardInterrupt):
        live.run_suite("signal", False, False, True, False)
    monkeypatch.undo()
    monkeypatch.setattr(gate, "state_dir", lambda: tmp_path / "state")
    monkeypatch.setattr(live.paths, "cache_dir", lambda: tmp_path / "cache")
    monkeypatch.setattr(live, "NOTIFY", tmp_path / "owner-notify")
    told = _told(tmp_path, live)
    _dead(monkeypatch, live, "a" * 32)
    assert "the run" in told.read_text()


@pytest.mark.parametrize(("hours", "red"), [(None, False), (29, False), (31, True)])
def test_a_nightly_run_that_never_came_is_reported_by_the_other_timer(
    tmp_path, monkeypatch, live, hours, red
):
    monkeypatch.setattr(gate.AfterMerge, "check", lambda self, start: 0)
    monkeypatch.setattr(sys, "argv", ["run.py", "after-merge"])
    monkeypatch.setattr(live, "run_telegram", _green("telegram"))
    monkeypatch.setattr(live, "run_signal", _green("signal"))
    if hours is not None:
        assert _run(live) == 0
        # A hand run of one messenger is not the nightly check.
        now = time.time()
        monkeypatch.setattr(time, "time", lambda: now + hours * 3600)
        assert _run(live, "signal") == 0
    for _ in range(2):
        assert live.main() == 0
    assert gate.marker_path().exists() == red
    found = list((tmp_path / "cache").rglob("2*.json"))
    assert len(found) == (0 if hours is None else 3 if red else 2)


def _at(monkeypatch, hours):
    """Moves the clock on by these hours, from now."""
    now = time.time() + hours * 3600
    monkeypatch.setattr(time, "time", lambda: now)


@pytest.fixture
def nightly(tmp_path, monkeypatch, live):
    """`run(source)`: a green run of the published release, or of the build of a merge."""
    monkeypatch.setattr(live, "tested_build", _load_suite_run().tested_build)
    monkeypatch.setattr(
        release, "install_latest", lambda *args: release.Release(tmp_path / "no-ragon", "v9.9.9")
    )
    monkeypatch.setattr(bridge, "RAGON", tmp_path / "no-ragon")
    monkeypatch.setattr(gate.AfterMerge, "check", lambda self, start: 0)
    monkeypatch.setattr(live, "run_telegram", _green("telegram"))
    monkeypatch.setattr(live, "run_signal", _green("signal"))

    def run(source="release"):
        if source == MATCHED:
            (tmp_path / "state" / release.USE_INSTALLED).write_text("x")
        assert _run(live) == 0
        assert _latest(tmp_path)["build"]["source"] == source

    return run


def _timer(monkeypatch, live_run):
    monkeypatch.setattr(sys, "argv", ["run.py", "after-merge"])
    assert live_run.main() == 0


def test_a_run_after_a_merge_does_not_stand_for_the_nightly_one(monkeypatch, live, nightly):
    nightly()
    _at(monkeypatch, 20)
    nightly(MATCHED)
    _timer(monkeypatch, live)
    assert not gate.marker_path().exists()
    _at(monkeypatch, 11)
    _timer(monkeypatch, live)
    assert "harness: the run" in gate.marker_path().read_text()


@pytest.mark.parametrize(("failed_step", "code"), [("install", 3), ("setup", 1)])
def test_an_attempt_without_the_published_release_does_not_reset_the_nightly_clock(
    tmp_path, monkeypatch, live, nightly, failed_step, code
):
    nightly()
    _at(monkeypatch, 29)
    if failed_step == "install":
        monkeypatch.setattr(release, "install_latest", _breaks)
    else:
        monkeypatch.setattr(live, "tested_build", _breaks)
    assert _run(live) == code
    _at(monkeypatch, 2)
    _timer(monkeypatch, live)
    assert any(r["check"] == "the run" for r in _latest(tmp_path)["results"])


def test_a_missed_night_stays_visible_until_a_nightly_run_comes(
    tmp_path, monkeypatch, live, nightly
):
    nightly()
    _at(monkeypatch, 31)
    _timer(monkeypatch, live)
    _at(monkeypatch, 1)
    nightly(MATCHED)
    assert gate.marker_path().exists(), "main's green says nothing of the night"
    # Reported again after another night, not every quarter hour.
    written = len(list((tmp_path / "cache" / "reports").iterdir()))
    _timer(monkeypatch, live)
    assert len(list((tmp_path / "cache" / "reports").iterdir())) == written
    _at(monkeypatch, 31)
    _timer(monkeypatch, live)
    assert _latest(tmp_path)["exit_code"] == 1
    nightly()
    assert not gate.marker_path().exists()


# Two runs at once -----------------------------------------------------------------------------------


def test_a_second_run_waits_so_the_last_result_is_the_last_runs(tmp_path, monkeypatch, live):
    """A green run that overlapped a red one took its marker away, or its report was overwritten."""
    began, go_on, order = threading.Event(), threading.Event(), []

    def half(run, *args):
        red = not order
        order.append("red" if red else "green")
        if red:
            began.set()
            assert go_on.wait(30)
            _breaks()
        _green("signal")(run)

    monkeypatch.setattr(live, "run_signal", half)
    codes = {}
    runs = [
        threading.Thread(target=lambda n=n: codes.update({n: _run(live, "signal")}))
        for n in ("first", "second")
    ]
    runs[0].start()
    assert began.wait(30)
    runs[1].start()
    runs[1].join(1)
    waited = order == ["red"]
    go_on.set()
    for one in runs:
        one.join(30)
    assert waited, "the second run asked the same messenger beside the first"
    assert codes == {"first": 1, "second": 0}
    assert _latest(tmp_path)["exit_code"] == 0


def test_a_reader_never_sees_half_a_report_or_none(tmp_path, monkeypatch):
    first = report.Run(started=1.0)
    report.write(first, tmp_path)
    report.write_receipt(first, tmp_path)
    before = (tmp_path / "receipt.json").read_text()
    (tmp_path / "reader").hardlink_to(tmp_path / "receipt.json")
    seen = []
    link = Path.symlink_to

    def watched(self, target, *args):
        seen.append((tmp_path / "latest.json").exists() and (tmp_path / "latest.md").exists())
        link(self, target, *args)

    monkeypatch.setattr(Path, "symlink_to", watched)
    second = report.Run(started=90.0)
    report.write(second, tmp_path)
    report.write_receipt(second, tmp_path)
    assert (tmp_path / "receipt.json").read_text() != before
    assert (tmp_path / "reader").read_text() == before, "the receipt was rewritten in place"
    assert seen and all(seen)
    assert json.loads((tmp_path / "latest.json").read_text())["started"] == "1970-01-01T00:01:30Z"


# Which build answered -------------------------------------------------------------------------------


def test_a_release_that_could_not_be_installed_is_never_green(tmp_path, monkeypatch, live):
    monkeypatch.setattr(live, "tested_build", _load_suite_run().tested_build)
    monkeypatch.setattr(release, "install_latest", _breaks)
    monkeypatch.setattr(bridge, "RAGON", tmp_path / "no-ragon")
    monkeypatch.setattr(live, "run_telegram", _green("telegram"))
    monkeypatch.setattr(live, "run_signal", _green("signal"))
    assert _run(live) == 3


@pytest.fixture
def daemons(tmp_path, monkeypatch, live):
    """The bridges of this machine: the tested build's program, and two units that run it.

    systemctl and the status files are stand-ins; `device` is the name of the one that answers.
    """
    built = tmp_path / "built"
    built.mkdir()
    for path in (built / "ragon", built / "ragon-signal", tmp_path / "daemon"):
        path.write_text("built")
    monkeypatch.setattr(bridge, "RAGON", built / "ragon")
    monkeypatch.setattr(signal_device, "DAEMON", tmp_path / "daemon")
    monkeypatch.setattr(signal_device, "RUNTIME", tmp_path / "run", raising=False)
    monkeypatch.setattr(signal_device, "other_daemon", OTHER_DAEMON)
    monkeypatch.setattr(signal_device.platform, "node", lambda: "node-a")
    later = int(time.time()) + 3600
    there = SimpleNamespace(
        device="Ragon (node-a)",
        program=tmp_path / "daemon",
        started={DEFAULT: later, WORK: later},
        pid={DEFAULT: 11, WORK: 12},
        runs={DEFAULT: tmp_path / "daemon", WORK: tmp_path / "daemon"},
        heard={"ragon-signal": 3600, "ragon-signal-work": 3600},
        meanwhile=lambda: None,
    )
    real = subprocess.run

    def systemctl(argv, **kwargs):
        if argv[0] != "systemctl":
            return real(argv, **kwargs)
        unit = argv[2]
        if "--value" in argv:
            return SimpleNamespace(returncode=0, stdout=f"@{there.started[unit]}\n")
        shown = (
            f"MainPID={there.pid[unit]}\nExecMainStartTimestamp=@{there.started[unit]}\n"
            f"ExecStart={{ path={there.runs[unit]} ; argv[]=serve }}\n"
        )
        return SimpleNamespace(returncode=0, stdout=shown)

    monkeypatch.setattr(subprocess, "run", systemctl)
    monkeypatch.setattr(signal_suite, "SignalRpc", lambda *args: _device(there.device))

    def write_status():
        for folder, after in there.heard.items():
            (tmp_path / "run" / folder).mkdir(parents=True, exist_ok=True)
            status = {"lastOwnerMessageMs": (time.time() + after) * 1000}
            (tmp_path / "run" / folder / "status.json").write_text(json.dumps(status))

    there.write_status = write_status

    def suite(rpc, root, cache, run, queue):
        def run_all():
            _green("signal")(run)
            write_status()
            there.meanwhile()

        return SimpleNamespace(run_all=run_all)

    monkeypatch.setattr(signal_suite, "SignalSuite", suite)
    return there


@pytest.mark.parametrize("unit", [DEFAULT, WORK])
@pytest.mark.parametrize(
    "daemon", ["same", "other", "missing", "not restarted", "another program", "stopped"]
)
def test_signal_counts_only_when_the_tested_builds_daemon_answered(live, daemons, daemon, unit):
    """The other unit always runs the tested build: it is not the one that answers."""
    daemons.device = "Ragon (node-a)" if unit == DEFAULT else "Ragon (node-a, work)"
    if daemon == "other":
        daemons.program.write_text("older")
    if daemon == "missing":
        daemons.program.unlink()
    if daemon == "not restarted":
        daemons.started[unit] -= 7200
    if daemon == "another program":
        daemons.runs[unit] = "/opt/else/ragon-signal"
    if daemon == "stopped":
        daemons.pid[unit] = 0
    assert _run(live, "signal") == (0 if daemon == "same" else 3)


@pytest.mark.parametrize(
    "device",
    ["Ragon (node-b)", "Ragon (node-b, work)", "Ragon (work)", "Ragon", "Ragon (node-a, W)"],
)
def test_a_bridge_whose_unit_cannot_be_told_proves_no_build(tmp_path, live, daemons, device):
    daemons.device = device
    assert _run(live, "signal") == 3
    assert device not in (tmp_path / "cache" / "reports" / "latest.md").read_text()


@pytest.mark.parametrize("linked", ["changed", "ambiguous", "single"])
def test_signal_pins_the_reply_device_to_the_validated_daemon(monkeypatch, live, daemons, linked):
    signal_rpc = _SIGNAL_RPC
    suite = _SIGNAL_SUITE
    rpc = signal_rpc.__new__(signal_rpc)
    rpc.number, rpc.debug = "+15550000000", None
    rpc.lock, rpc.notes, rpc.order = threading.Lock(), {}, []
    rpc.bridge_name = rpc.bridge_device = None
    default = {"id": 2, "name": "Ragon (node-a)"}
    work = {"id": 3, "name": "Ragon (node-a, work)"}
    first = [default, work] if linked == "ambiguous" else [default]
    second = [work] if linked == "changed" else first
    listings = iter([first, second])
    responding = default if linked == "single" else work
    daemons.heard["ragon-signal-work"] = 3600 if linked == "ambiguous" else -3600
    daemons.write_status()

    def request(method, params):
        if method == "listDevices":
            return next(listings)
        assert method == "send" and params["message"] == "/new"
        envelope = {
            "sourceNumber": rpc.number,
            "sourceDevice": responding["id"],
            "syncMessage": {
                "sentMessage": {
                    "destinationNumber": rpc.number,
                    "message": "New thread",
                    "timestamp": 1,
                }
            },
        }
        note = {"method": "receive", "params": {"envelope": envelope}}
        rpc.process = SimpleNamespace(stdout=[json.dumps(note)])
        rpc._read()
        return None

    rpc.request = request
    rpc.wait = lambda predicate, timeout: predicate()
    rpc.close = lambda: None
    monkeypatch.setattr(signal_suite, "SignalRpc", lambda *args: rpc)
    monkeypatch.setattr(signal_suite, "SignalSuite", suite)
    for check in ("rich", "hostile", "voice", "night", "long_and_stop", "typo", "search"):
        monkeypatch.setattr(suite, f"check_{check}", lambda self: None)

    assert _run(live, "signal") == (0 if linked == "single" else 1)
    if linked == "changed":
        assert rpc.bridge_device == default["id"]
        assert not rpc.notes


def test_a_unit_that_took_no_message_of_this_run_did_not_answer_it(live, daemons):
    daemons.heard["ragon-signal"] = -3600
    assert _run(live, "signal") == 3


@pytest.mark.parametrize("meanwhile", ["nothing", "restarted", "another process", "replaced"])
def test_a_daemon_changed_during_the_exchange_did_not_prove_the_build(live, daemons, meanwhile):
    def change():
        if meanwhile == "restarted":
            daemons.started[DEFAULT] += 60
        if meanwhile == "another process":
            daemons.pid[DEFAULT] += 1
        if meanwhile == "replaced":
            daemons.program.write_text("another")

    daemons.meanwhile = change
    assert _run(live, "signal") == (0 if meanwhile == "nothing" else 3)


@pytest.mark.parametrize(
    "proven",
    [
        "signal",
        "both",
    ],
)
def test_another_messengers_green_does_not_clear_telegrams_marker(
    tmp_path, monkeypatch, live, proven
):
    monkeypatch.setattr(live, "run_signal", _green("signal"))
    gate.update_marker(1, tmp_path / "r.md", ["telegram: rich answer"], {})
    monkeypatch.setattr(live, "run_telegram", _green("telegram"))
    assert _run(live, "signal" if proven == "signal" else None) == 0
    assert gate.marker_path().exists() == (proven == "signal")


RELEASE, MERGE = {"source": "release"}, {"source": MATCHED}


@pytest.mark.parametrize(
    ("red", "green", "cleared"),
    [
        (RELEASE, RELEASE, True),
        (MERGE, MERGE, True),
        (RELEASE, MERGE, True),
        (MERGE, RELEASE, False),
    ],
)
def test_the_releases_green_does_not_clear_mains_failure(tmp_path, live, red, green, cleared):
    """Main has every fix of the release; the release does not have main's newest fault."""
    gate.update_marker(1, tmp_path / "r.md", ["telegram: rich answer"], red)
    gate.update_marker(0, tmp_path / "g.md", [], green)
    assert gate.marker_path().exists() != cleared


def test_a_second_failure_does_not_hide_the_first(tmp_path, live):
    md = tmp_path / "r.md"
    gate.update_marker(1, md, ["telegram: rich answer"], RELEASE)
    gate.update_marker(1, md, ["signal: search"], RELEASE, ())
    assert "telegram: rich answer" in gate.marker_path().read_text()
    assert gate.update_marker(0, md, [], RELEASE, ("signal",)) == "kept"
    assert "telegram: rich answer" in gate.marker_path().read_text()
    assert "signal: search" not in gate.marker_path().read_text()
    assert gate.update_marker(0, md, [], RELEASE, ("telegram",)) == "cleared"


@pytest.mark.parametrize(("source", "kept"), [(MATCHED, True), ("release", False)])
def test_a_marker_from_before_the_list_keeps_its_build(tmp_path, live, source, kept):
    gate.state_dir().mkdir(parents=True, exist_ok=True)
    gate.marker_path().write_text(
        "The live messenger test failed: no patch release until a green run.\nreport: r.md\n"
        f"failed: telegram: rich answer\nat: 2027-01-01T00:00:00Z\nsource: {source}\n"
    )
    gate.update_marker(0, tmp_path / "g.md", [], RELEASE)
    assert gate.marker_path().exists() == kept


# The after-merge trigger ----------------------------------------------------------------------------


def _git(repo, *args):
    return subprocess.run(
        ["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@t.test", *args],
        check=True,
        capture_output=True,
        text=True,
    ).stdout.strip()


@pytest.fixture
def merged(tmp_path, monkeypatch):
    """A checkout, and `merge(path)`: a commit on its origin/main that is built and installed."""
    monkeypatch.setattr(gate, "state_dir", lambda: tmp_path / "state")
    monkeypatch.setattr(gate, "installed_stamp", lambda: "key")
    monkeypatch.setattr(gate.AfterMerge, "checkout_key", lambda self: "key")
    monkeypatch.setattr(
        gate.AfterMerge, "accounts_service_has", lambda self, commit: True, raising=False
    )
    origin, checkout = tmp_path / "origin", tmp_path / "checkout"
    origin.mkdir()
    _git(origin, "init", "-q", "-b", "main")
    _git(origin, "commit", "-q", "--allow-empty", "-m", "start")
    _git(tmp_path, "clone", "-q", str(origin), str(checkout))
    trigger = gate.AfterMerge(checkout)

    def merge(path):
        (origin / path).parent.mkdir(parents=True, exist_ok=True)
        (origin / path).write_text("changed")
        _git(origin, "add", ".")
        _git(origin, "commit", "-q", "-m", path)
        _git(checkout, "pull", "-q")

    trigger.check(lambda: 0)
    return trigger, merge


@pytest.mark.parametrize(
    ("path", "runs"),
    [
        ("ragon-rs/chat/src/hub.rs", 1),
        ("ragon-rs/web/src/server.rs", 1),
        ("dreamference/accounts/service.py", 1),
        ("codex-patches/0001-a.patch", 1),
        ("docs/index.md", 0),
    ],
)
def test_a_merge_the_bridges_depend_on_starts_the_check(merged, path, runs):
    trigger, merge = merged
    merge(path)
    started = []
    trigger.check(lambda: started.append(path) or 0)
    trigger.check(lambda: started.append(path) or 0)
    assert len(started) == runs


def test_an_accounts_change_waits_for_the_running_service(merged, monkeypatch):
    """The installed build's stamp does not hash the accounts service."""
    trigger, merge = merged
    has = [False]
    monkeypatch.setattr(
        gate.AfterMerge, "accounts_service_has", lambda self, commit: has[0], raising=False
    )
    started = []
    merge("dreamference/accounts/service.py")
    trigger.check(lambda: started.append("accounts") or 0)
    assert started == []
    # A bridge change is tested meanwhile, and does not pass the accounts change off as tested.
    merge("ragon-rs/chat/src/hub.rs")
    trigger.check(lambda: started.append("chat") or 0)
    trigger.check(lambda: started.append("again") or 0)
    assert started == ["chat"]
    has[0] = True
    trigger.check(lambda: started.append("accounts") or 0)
    trigger.check(lambda: started.append("again") or 0)
    assert started == ["chat", "accounts"]


@pytest.mark.parametrize("case", ["same", "older file", "file missing", "not restarted", "no unit"])
def test_the_running_accounts_service_is_compared_with_the_commit(tmp_path, monkeypatch, case):
    repo, site = tmp_path / "repo", tmp_path / "site"
    for root in (repo, site):
        (root / "dreamference" / "accounts").mkdir(parents=True)
        (root / "dreamference" / "__init__.py").write_text("")
        for name in ("__init__.py", "service.py"):
            (root / "dreamference" / "accounts" / name).write_text(f"NAME = {name!r}\n")
    _git(repo, "init", "-q", "-b", "main")
    _git(repo, "add", ".")
    _git(repo, "commit", "-q", "-m", "start")
    if case == "older file":
        (site / "dreamference" / "accounts" / "service.py").write_text("NAME = 'older'\n")
    if case == "file missing":
        (site / "dreamference" / "accounts" / "service.py").unlink()
    python = tmp_path / "python"
    python.write_text(f'#!/bin/sh\nPYTHONPATH={site} exec {sys.executable} "$@"\n')
    python.chmod(0o755)
    started = int(time.time()) + (-3600 if case == "not restarted" else 3600)
    real = subprocess.run

    def systemctl(argv, **kwargs):
        if argv[0] != "systemctl":
            return real(argv, **kwargs)
        if case == "no unit":
            return SimpleNamespace(returncode=0, stdout="ExecMainStartTimestamp=\n")
        shown = f"ExecStart={{ path={python} ; argv[]=x }}\nExecMainStartTimestamp=@{started}\n"
        return SimpleNamespace(returncode=0, stdout=shown)

    monkeypatch.setattr(subprocess, "run", systemctl)
    monkeypatch.setattr(gate, "state_dir", lambda: tmp_path / "state")
    assert gate.AfterMerge(repo).accounts_service_has("HEAD") == (case == "same")


@pytest.mark.parametrize("unfinished", [3, 15])
def test_a_run_that_proved_nothing_leaves_the_merge_untested(merged, monkeypatch, unfinished):
    trigger, merge = merged
    merge("ragon-rs/chat/src/hub.rs")
    results = [unfinished, 0]
    started = []

    def suite():
        started.append(True)
        return results.pop(0)

    trigger.check(suite)
    trigger.check(suite)
    assert len(started) == 1, "a blocked run is not repeated every quarter hour"
    now = time.time()
    monkeypatch.setattr(gate.time, "time", lambda: now + 7 * 3600)
    trigger.check(suite)
    trigger.check(suite)
    assert len(started) == 2


def test_the_trigger_reads_the_suites_own_exit_code(monkeypatch):
    live_run = _load_suite_run()

    def systemctl(argv, **kwargs):
        # `systemctl start` of a failed oneshot answers 1 whatever the unit's code was.
        shown = "show" in argv
        return SimpleNamespace(returncode=0 if shown else 1, stdout="3\n" if shown else "")

    monkeypatch.setattr(live_run.subprocess, "run", systemctl)
    assert live_run.start_suite_unit() == 3
