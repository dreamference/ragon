"""An advisor on three machines, behind `[features] advisor_mac_chain`: the shipped commands of whole boxes."""

import contextlib
import json
import os
import signal
import socket
import subprocess
import sys
import time
import urllib.request
from collections.abc import Iterator
from dataclasses import replace
from pathlib import Path
from types import SimpleNamespace

import pytest
from advisor_box import AdvisorBox
from advisor_stage_peer import public_line, read_key, write_key
from test_advisor_command import FakeKeys, FakeProbe, FakeSource, FakeSystem, pinned
from test_advisor_real import _chat, _running, fake_get, needs_proc

from dreamference.advisor import (
    AdvisorEnv,
    AdvisorState,
    HuggingFaceSource,
    ManifestEntry,
    ModelHashError,
    ModelStore,
    ProcessAdvisorEngine,
    StubAdvisorEngine,
)
from dreamference.advisor.link_binding import LINK_FILES
from dreamference.advisor.process_engine import GIVE_UP_S, LOG_NAME, NEXT_WAIT_S
from dreamference.advisor.stage_layout import MAC_CHAIN, PAIR
from dreamference.advisor.stage_log import StageLog
from dreamference.advisor.stage_record import StageRecord
from dreamference.cli import advisor_command
from dreamference.cli.advisor_command import CHAIN_USAGE, USAGE, AdvisorCommand
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_serve import NodeServe

NAMES = ("mini-a", "mini-b", "mini-c", "mini-d")
IDS = tuple(f"{letter * 8}-0000-4000-8000-000000000000" for letter in "abcd")
ON = "[features]\nadvisor_mac_chain = true\n"
OFF = "[features]\nadvisor_mac_chain = false\n"
WITHOUT = "Sessions can continue without advice."
not_windows = pytest.mark.skipif(
    sys.platform == "win32",
    reason="Windows offers no chain of Macs: there setup takes no --machines, switch or not",
)
FOREIGN = (
    "token=made-up-for-this-test"  # starts a line that is none of the stage program's messages
)


class ChainBox(AdvisorBox):
    """One of four paired machines; the first three are named in the setup."""

    program_name = MAC_CHAIN.program
    program_folder = "bin"  # on PATH: no release carries it

    def __init__(self, homes: list[Path], stage: int, ports: dict[str, int]) -> None:
        super().__init__(homes[stage], homes[max(stage - 1, 0)], stage, ports)
        self.homes = homes
        self.limits: dict[str, float | str] = {}  # what this machine's box.json sets of the waits
        self.traits["peer_probe_s"] = 10.0  # the stand-in ssh starts a Python for every record

    def config(self) -> dict:
        others = {
            IDS[each]: {"name": NAMES[each], "home": str(home), "address": f"127.0.0.{each + 1}"}
            for each, home in enumerate(self.homes)
            if each != self.half
        }
        return {
            "far": str(self.far),
            "name": f"{NAMES[self.half]}.local",
            "address": f"127.0.0.{self.half + 1}",
            "others": others,
            **self.limits,
        }

    def switch(self, text: str) -> None:
        (self.home / "ragon.toml").write_text(text)

    def chain(self, *names: str) -> "subprocess.CompletedProcess[str]":
        return self.run("setup", "--machines", *(names or NAMES[:3]))

    def state(self) -> AdvisorState:
        return AdvisorState.read(self.root)

    def lines(self) -> list[str]:
        """What `status` says of the stages."""
        said = self.run("status").stdout.splitlines()
        return [line for line in said if line.startswith("stage ")]

    def front(self) -> str:
        url = f"http://127.0.0.1:{self.ports['front']}/v1/models"
        with urllib.request.urlopen(url, timeout=12) as reply:
            return json.load(reply)["data"][0]["state"]


@pytest.fixture
def minis(tmp_path: Path) -> Iterator[list[ChainBox]]:
    """Four paired machines with the switch on; nothing is set up."""
    homes = [tmp_path / name for name in NAMES]
    for home in homes:
        key = AdvisorBox.key(home)
        key.parent.mkdir(parents=True)
        own = write_key(key)
        key.with_name(f"{key.name}.pub").write_text(f"{public_line(own)} me@box\n")
    with socket.socket() as link, socket.socket() as front:
        # Keep the link port on all loopback addresses used by the stages. The
        # stand-ins set SO_REUSEADDR, so they can listen on the held ports.
        link.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        link.bind(("", 0))
        front.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        front.bind(("127.0.0.1", 0))
        ports = {"link": link.getsockname()[1], "front": front.getsockname()[1]}
        boxes = [ChainBox(homes, stage, ports) for stage in range(len(NAMES))]
        for box in boxes:
            box.write()
            box.switch(ON)
        yield boxes
        for box in boxes:
            box.run("remove")


def _set_up(minis: list[ChainBox]) -> None:
    for box in reversed(minis[:3]):
        log = StageLog(box.root / LOG_NAME)
        done = box.chain()
        assert done.returncode == 0, (
            f"{done.stdout}{done.stderr}\nStage {box.half} engine log ({log.path}):\n"
            f"{log.tail().decode('utf-8', 'replace')}"
        )


@needs_proc
def test_three_stage_setup_failure_reports_the_engine_log(minis) -> None:
    box = minis[2]
    marker = "fixture stage stopped before listening"
    box.limits.update(ends=True, says=marker)
    box.write()

    with pytest.raises(AssertionError, match="the engine stopped at start") as failed:
        _set_up(minis)
    assert marker in (box.root / "engine.log").read_text()
    if marker not in str(failed.value):
        pytest.fail("the setup assertion omitted the engine log")


def _kill(box: ChainBox) -> None:
    os.kill(int((box.root / "engine.pid").read_text().split()[0]), signal.SIGKILL)
    deadline = time.monotonic() + 10
    address = (f"127.0.0.{box.half + 1}", box.ports["link"])
    with contextlib.suppress(ConnectionRefusedError):
        while time.monotonic() < deadline:
            socket.create_connection(address, 1).close()
            time.sleep(0.05)


@needs_proc
def test_the_same_setup_on_three_machines_writes_the_three_stages(minis) -> None:
    _set_up(minis)
    keys = [public_line(read_key(AdvisorBox.key(box.home))) for box in minis[:3]]
    for stage, box in enumerate(minis[:3]):
        state = box.state()
        assert (state.installed, state.half, state.split) == (True, stage, "0-15/16-31/32-47")
        assert [each["name"] for each in state.machines] == list(NAMES[:3])
        assert (box.root / "link.peers").read_text().strip() == keys[1 if stage == 0 else stage - 1]
        assert (box.root / "link.next").exists() == (stage == 1)
    assert (minis[1].root / "link.next").read_text().strip() == keys[2]
    # Only the first stage takes questions, so only its machine's sessions have an address to ask.
    assert [bool(box.state().url) for box in minis[:3]] == [True, False, False]
    assert _chat(f"http://127.0.0.1:{minis[0].ports['front']}")[0] == 200


@needs_proc
def test_three_machines_say_that_the_settings_of_two_dgx_spark_are_not_for_them(minis) -> None:
    for box in minis[:3]:
        box.switch(f"{ON}advisor_drafts = true\nadvisor_8bit_weights = true\n")
    for box in reversed(minis[:3]):
        done = box.chain()
        assert done.returncode == 0, done.stdout + done.stderr
        for said in (done.stdout, box.run("status").stdout):
            assert "advisor_drafts is on, but it is for two DGX Spark only: no drafts here." in said
            assert "advisor_8bit_weights is on, but it is for two DGX Spark only: no 8-bit" in said
        assert (box.state().draft, box.state().weights) == (0, "")
    assert minis[0].run("status").returncode == 0


@needs_proc
def test_status_names_each_stage_and_says_which_one_is_lost(minis) -> None:
    _set_up(minis)
    for stage, box in enumerate(minis[:3]):
        assert box.lines() == [
            f"stage {each} {NAMES[each]}{' (this machine)' if each == stage else ''}: answering"
            for each in range(3)
        ]
        assert box.run("status").returncode == 0
    assert minis[0].front() == "ready"
    _kill(minis[2])
    assert minis[0].front() == "loading"  # no question is sent into a chain with a stage missing
    for box in minis[:3]:
        done = box.run("status")
        assert done.returncode == 1 and WITHOUT in done.stdout, done.stdout
        assert [line.split(": ")[1] for line in box.lines()] == [
            "answering", "answering", "not answering",
        ]  # fmt: skip
    assert minis[2].chain().returncode == 0
    assert minis[0].front() == "ready"


@needs_proc
def test_a_stage_of_another_program_is_named_and_the_chain_is_not_healthy(minis) -> None:
    minis[1].write("build")
    assert [box.chain().returncode for box in reversed(minis[:3])] == [0, 0, 1]
    assert minis[0].front() == "loading"
    assert "set up differently" in minis[0].lines()[1]
    assert minis[0].run("status").returncode == 1


def _failed_setup(box: ChainBox, **limits: float | str) -> str:
    """What a setup said that failed under these limits; it left nothing of itself behind."""
    box.limits = limits
    box.write()
    done = box.chain()
    assert done.returncode == 1 and "Traceback" not in done.stdout + done.stderr, done.stderr
    state = box.state()
    assert (state.installed, state.half, state.machines) == (False, None, [])
    assert not [name for name in (*LINK_FILES, "engine.pid") if (box.root / name).exists()]
    assert _running(box.program) == []
    assert "any earlier setup are as they were before" in done.stdout, done.stdout
    # The message is copied into bug reports: it names no machine's address and no home folder.
    assert not [text for text in (str(box.home), "127.0.0.") if text in done.stdout], done.stdout
    assert "~/.local/share/dreamference/advisor/engine.log" in done.stdout, done.stdout
    return done.stdout + done.stderr


@needs_proc
def test_a_stage_whose_load_took_long_still_says_that_the_next_one_is_not_there(minis) -> None:
    """Setup's limit for the wait starts at the end of the load, and leaves the stage time to end."""
    limits = {"start_wait_s": 5, "load_s": 2, "next_wait_s": 4, "give_up_s": 10}
    said = _failed_setup(minis[1], **limits, free_s=2)
    assert (
        "the engine stopped at start: cannot reach stage 2. Check that it is running; see ~/"
        in said
    ), said
    assert "did not listen" not in said


@needs_proc
@pytest.mark.parametrize("there", [False, True])
def test_a_load_over_its_limit_is_called_that_and_the_next_stage_is_asked(
    minis, there: bool
) -> None:
    """The program never comes to its wait for the next stage, so setup asks for that one itself."""
    if there:
        assert minis[2].chain().returncode == 0
    limits = {"start_wait_s": 2, "load_s": 100, "next_wait_s": 1, "give_up_s": 1}
    said = _failed_setup(minis[1], **limits, says=f"{FOREIGN} {minis[1].home} 127.0.0.3")
    answer = "stage 2 answered" if there else "stage 2 does not answer"
    assert f"within 2 s: by its log it was still loading, and {answer}; see ~/" in said, said
    assert FOREIGN not in said and "The reason is in the log." in said, said


@needs_proc
def test_an_unrecognized_reason_at_start_stays_in_the_log(minis) -> None:
    home = minis[1].home
    said = _failed_setup(minis[1], ends=True, says=f"{FOREIGN} {home} 127.0.0.3:7611")
    assert "the engine stopped at start: the reason is in the log; see ~/" in said, said
    assert FOREIGN not in said
    own = f"ragon-mac-stage: cannot read {home}/.ssh/key for 127.0.0.3:7611"
    said = _failed_setup(minis[1], ends=True, says=own)
    assert ".ssh/key" not in said
    shown = "the reason is in the log; see ~/"
    assert f"the engine stopped at start: {shown}" in said, said


@needs_proc
@pytest.mark.parametrize(
    ("ends", "diagnostic"),
    [
        (True, "ragon-mac-stage: {}"),
        (False, "ragon-mac-stage: {}"),
        (True, "ragon-mac-stage: --up-wait takes a whole number above 0, not {}"),
    ],
    ids=["early-exit", "load-timeout", "rejected-argument"],
)
def test_stage_diagnostic_values_stay_in_the_log(minis, ends: bool, diagnostic: str) -> None:
    marker = "made-up-private-stage-value"
    box = minis[1]
    said = _failed_setup(box, ends=ends, says=diagnostic.format(marker), start_wait_s=2, load_s=100)
    assert diagnostic.format(marker) in (box.root / "engine.log").read_text()
    assert marker not in said
    assert "the reason is in the log" in said.lower()


@needs_proc
@pytest.mark.parametrize("ends", [True, False], ids=["early-exit", "load-timeout"])
def test_setup_shows_how_to_enable_a_stage_that_refused(minis, ends: bool) -> None:
    diagnostic = (
        "ragon-mac-stage: refused: the Mac advisor chain is switched off "
        "(RAGON_ADVISOR_MAC_CHAIN=1 turns it on)"
    )
    said = _failed_setup(minis[1], ends=ends, says=diagnostic, start_wait_s=2, load_s=100)
    assert "Set RAGON_ADVISOR_MAC_CHAIN=1 to turn it on" in said
    assert diagnostic not in said


@needs_proc
@pytest.mark.parametrize("stuck", [{"free_s": 100}, {"silent": True}], ids=["said", "silent"])
def test_a_stage_that_does_not_end_after_its_wait_is_stopped_and_its_reason_shown(
    minis, stuck: dict
) -> None:
    """Whether the program gave its reason before setup's limit or only while it was stopped."""
    said = _failed_setup(minis[1], start_wait_s=12, next_wait_s=1, give_up_s=2, **stuck)
    assert "within 3 s after its load: it listens only once stage 2 is there" in said, said
    assert "Cannot reach stage 2. Check that it is running" in said, said


@not_windows
def test_a_fourth_mini_stays_a_plain_node(minis) -> None:
    done = minis[3].chain()
    assert done.returncode == 1
    assert "stays an ordinary node. Nothing was changed." in done.stdout
    assert not list(minis[3].root.glob("*.*"))  # no state, no key, no process, no log
    assert minis[3].run("status").returncode == 3


@needs_proc
@pytest.mark.parametrize("here", [0, 1])
def test_a_machine_that_is_not_paired_is_refused_and_nothing_is_written(minis, here: int) -> None:
    done = minis[here].chain("mini-a", "mini-b", "mini-z")
    assert done.returncode == 1 and "Traceback" not in done.stdout + done.stderr
    assert "mini-z" in done.stdout, done.stdout
    assert minis[here].state().half is None and not (minis[here].root / "engine.pid").exists()


@needs_proc
@pytest.mark.parametrize("here", [0, 1, 2])
def test_a_machine_that_is_off_is_refused_and_nothing_is_written(minis, here: int) -> None:
    (minis[here].home / "bin" / "ssh").write_text(
        "#!/bin/sh\necho no route to host >&2\nexit 255\n"
    )
    done = minis[here].chain()
    assert done.returncode == 1 and "Traceback" not in done.stdout + done.stderr
    assert "❌" in done.stdout
    assert minis[here].state().half is None and not (minis[here].root / "engine.pid").exists()


@needs_proc
def test_the_first_machine_does_not_call_the_advisor_set_up_while_a_stage_is_missing(minis) -> None:
    last = minis[2].chain()
    assert last.returncode == 0
    program = minis[1].program.read_text()
    minis[1].program.write_text("#!/bin/sh\necho broken >&2\nexit 3\n")
    middle, first = minis[1].chain(), minis[0].chain()
    assert (middle.returncode, first.returncode) == (1, 1)
    for done in (last, middle, first):
        assert "Advisor is set up" not in done.stdout and "on by default" not in done.stdout
    assert "but the Advisor does not answer yet" in first.stdout
    assert "stage 1 mini-b: not answering" in first.stdout
    assert minis[0].state().installed  # it answers as soon as the others do
    minis[1].program.write_text(program)
    assert minis[1].chain().returncode == 0
    assert minis[0].front() == "ready"
    again = minis[0].chain()
    assert again.returncode == 0 and "✅ Advisor is set up (stage 0" in again.stdout


@needs_proc
def test_a_streamed_question_goes_through_the_three_stages(minis) -> None:
    _set_up(minis)
    body = {"model": "m", "messages": [{"role": "user", "content": "hi"}], "stream": True}
    request = urllib.request.Request(
        f"http://127.0.0.1:{minis[0].ports['front']}/v1/chat/completions",
        json.dumps(body).encode(),
        {"Content-Type": "application/json"},
    )
    with urllib.request.urlopen(request, timeout=30) as reply:
        said = [line[6:] for line in reply.read().decode().split("\n") if line.startswith("data: ")]
    assert said[-1] == "[DONE]"
    pieces = [json.loads(line)["choices"][0]["delta"]["content"] for line in said[:-1]]
    assert len(pieces) == 2 and "".join(pieces) == "advice given"


@needs_proc
def test_a_machine_that_came_back_joins_after_its_setup_and_those_before_it(minis) -> None:
    _set_up(minis)
    _kill(minis[1])
    assert minis[0].run("status").returncode == 1
    for box in (minis[1], minis[0]):
        assert box.chain().returncode == 0
    assert minis[0].run("status").returncode == 0


@needs_proc
@pytest.mark.parametrize("gone", [0, 1, 2])
def test_a_pairing_that_is_removed_here_with_any_machine_ends_the_setup(minis, gone: int) -> None:
    _set_up(minis)
    here = minis[(gone + 1) % 3]
    pid = int((here.root / "engine.pid").read_text().split()[0])
    done = here.start("leave", IDS[gone])
    assert done.returncode == 0, done.stdout + done.stderr
    assert (here.state().half, here.state().machines) == (None, [])
    assert not Path(f"/proc/{pid}").exists()


@needs_proc
def test_a_pairing_with_the_fourth_mini_is_no_part_of_the_setup(minis) -> None:
    _set_up(minis)
    assert minis[1].start("leave", IDS[3]).returncode == 0
    assert minis[1].state().half == 1 and minis[0].run("status").returncode == 0


@needs_proc
@pytest.mark.parametrize("gone", [0, 1, 2])
def test_a_removed_pairing_with_any_machine_ends_the_setup_here(minis, gone: int) -> None:
    _set_up(minis)
    here = minis[(gone + 1) % 3]
    key = public_line(read_key(AdvisorBox.key(minis[gone].home)))
    keys = here.home / ".ssh" / "authorized_keys"
    forced = f"node serve-job --key {NodeServe.key_tag(key)}"
    keys.write_text(NodePairing.authorized_line(key, forced) + "\n")
    pid = int((here.root / "engine.pid").read_text().split()[0])
    asked = subprocess.run(
        [sys.executable, str(minis[gone].home / "bin" / "ssh"), IDS[here.half], "unpair"],
        capture_output=True, text=True, timeout=60, check=False,
        env={**os.environ, "HOME": str(minis[gone].home)},
    )  # fmt: skip
    assert asked.returncode == 0, asked.stdout + asked.stderr
    assert (here.state().half, here.state().machines) == (None, [])
    assert not [name for name in LINK_FILES if (here.root / name).exists()]
    assert not Path(f"/proc/{pid}").exists()


@needs_proc
def test_the_switch_off_after_a_setup_asks_nobody_and_remove_still_works(minis) -> None:
    _set_up(minis)
    for box in minis[:3]:
        box.switch(OFF)
    (minis[0].home / "bin" / "ssh").write_text("#!/bin/sh\ntouch $HOME/asked\nexit 255\n")
    done = minis[0].run("status")
    assert done.returncode == 1
    assert "advisor_mac_chain is off, so no session asks it" in done.stdout
    assert not (minis[0].home / "asked").exists()
    again = minis[0].run("setup", "--half", "0", "--peer", NAMES[1])
    assert again.returncode == 1 and "Remove it first" in again.stdout
    assert minis[0].state().installed
    pid = int((minis[0].root / "engine.pid").read_text().split()[0])
    assert minis[0].run("remove").returncode == 0
    assert not Path(f"/proc/{pid}").exists() and minis[0].state().machines == []


# ---- one command against injected seams ------------------------------------------------------


@pytest.fixture
def env(tmp_path: Path) -> AdvisorEnv:
    """A machine called mini-b with the switch on."""
    pair = AdvisorEnv(
        root=tmp_path / "advisor",
        engine=StubAdvisorEngine(),
        source=FakeSource(),
        system=FakeSystem(),
        probe=FakeProbe(),
        keys=FakeKeys(tmp_path),
        manifest_sha256=pinned(),
        peer_id=lambda name: f"id-{name}",
    )
    pair.chain = replace(pair, layout=MAC_CHAIN, own_names=lambda: {"mini-b", IDS[1]})
    pair.chain.chain = pair.chain
    return pair


def _asked(env: AdvisorEnv, *argv: str) -> int:
    return AdvisorCommand.run(list(argv), env=env)


def test_with_the_switch_off_the_command_does_not_know_three_machines(
    env, monkeypatch, capsys
) -> None:
    env.chain = None
    monkeypatch.setattr(env.probe, "measure", lambda peer: pytest.fail("the network was asked"))
    assert _asked(env, "setup", "--machines", *NAMES[:3]) == 2
    out = capsys.readouterr().out
    assert out.strip() == USAGE and "--machines" not in out
    assert _asked(env, "status") == 3
    assert "Macs" not in capsys.readouterr().out
    assert not env.root.exists() or not list(env.root.glob("*.json"))


@pytest.mark.parametrize(
    "text", ["", "[features]\n", OFF, '[features]\nadvisor_mac_chain = "yes"\n']
)
def test_the_switch_is_off_unless_the_settings_say_true(
    tmp_path, monkeypatch, capsys, text: str
) -> None:
    monkeypatch.setenv("HOME", str(tmp_path))
    config = tmp_path / "ragon.toml"
    config.write_text(text)
    assert AdvisorCommand.default_env(str(config)).chain is None
    words = ["--config", str(config), "advisor", "setup"]
    with pytest.raises(SystemExit) as ended:
        DreamferenceCLIController.run_cli([*words, "--machines", *NAMES[:3]])
    assert ended.value.code == 2
    with pytest.raises(SystemExit):
        DreamferenceCLIController.run_cli([*words, "--help"])
    assert "--machines" not in capsys.readouterr().out


def test_on_windows_the_switch_offers_no_chain_of_macs(tmp_path, monkeypatch) -> None:
    """The three-Mac chain is a Mac preview: on Windows the switch changes nothing."""
    config = tmp_path / "ragon.toml"
    config.write_text(ON)
    monkeypatch.setattr(sys, "platform", "win32")
    assert not AdvisorCommand.chain_enabled(str(config))


@not_windows
def test_with_the_switch_on_the_shipped_command_takes_three_machines(
    tmp_path, monkeypatch, capsys
) -> None:
    monkeypatch.setattr(advisor_command, "sys", SimpleNamespace(platform="darwin"))
    monkeypatch.setenv("HOME", str(tmp_path))
    config = tmp_path / "ragon.toml"
    config.write_text(ON)
    seen = []
    monkeypatch.setattr(
        AdvisorCommand,
        "run",
        classmethod(lambda cls, argv, env=None: seen.append((argv, env)) or 0),
    )
    words = ["--config", str(config), "advisor", "setup", "--machines", *NAMES[:3]]
    with pytest.raises(SystemExit):
        DreamferenceCLIController.run_cli(words)
    argv, env = seen[0]
    assert argv == ["setup", "--machines", *NAMES[:3]] and env.chain.layout is MAC_CHAIN
    with pytest.raises(SystemExit):
        DreamferenceCLIController.run_cli([*words[:4], "--help"])
    assert "--machines" in capsys.readouterr().out


def test_status_with_the_switch_on_and_nothing_set_up_names_the_chain_program(
    tmp_path, monkeypatch, capsys
) -> None:
    """Bug #3310: the missing program is the chain's, not the pair's."""
    monkeypatch.setattr(advisor_command, "sys", SimpleNamespace(platform="darwin"))
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("PATH", str(tmp_path))
    config = tmp_path / "ragon.toml"
    config.write_text(ON)
    assert AdvisorCommand.run(["status"], env=AdvisorCommand.default_env(str(config))) == 3
    said = capsys.readouterr().out
    assert MAC_CHAIN.program in said and PAIR.program not in said


@pytest.mark.parametrize(
    "text",
    [
        pytest.param(OFF, id="switch-off"),
        pytest.param(ON, id="switch-on"),
    ],
)
@not_windows
def test_a_dgx_spark_with_no_advisor_knows_nothing_of_three_macs(
    tmp_path, monkeypatch, capsys, text: str
) -> None:
    """Bug #772: the chain is for Macs, so on Linux its switch changes neither status nor usage."""
    monkeypatch.setattr(advisor_command, "sys", SimpleNamespace(platform="linux"))
    monkeypatch.setenv("HOME", str(tmp_path))
    program = tmp_path / ".local/share/dreamference/ragon/bin" / PAIR.program
    program.parent.mkdir(parents=True)
    program.write_text("#!/bin/sh\n")
    program.chmod(0o755)
    config = tmp_path / "ragon.toml"
    config.write_text(text)
    env = AdvisorCommand.default_env(str(config))
    assert AdvisorCommand.run(["status"], env=env) == 3
    said = capsys.readouterr().out
    assert said.startswith("Advisor: not set up.") and "Macs" not in said
    assert AdvisorCommand.run(["setup"], env=env) == 2
    assert capsys.readouterr().out.strip() == USAGE
    with pytest.raises(SystemExit) as ended:
        DreamferenceCLIController.run_cli(["--config", str(config), "advisor", "setup", "--help"])
    assert ended.value.code == 0
    help_text = capsys.readouterr().out
    assert "--half" in help_text and "--peer" in help_text
    assert "--machines" not in help_text


@pytest.mark.parametrize(
    "words",
    [
        ["--machines", "mini-a", "mini-b"],
        ["--machines", *NAMES],
        ["--machines", *NAMES[:3], "--half", "0"],
        ["--half", "0"],
        [],
    ],
)
def test_a_setup_that_mixes_or_misses_words_is_a_usage_error(env, capsys, words) -> None:
    assert _asked(env, "setup", *words) == 2
    assert capsys.readouterr().out.strip() == CHAIN_USAGE


@pytest.mark.parametrize("names", [("mini-b", "mini-b", "mini-c"), ("mini-a", "mini-b", "mini-a")])
def test_a_machine_named_twice_is_refused_before_anything(env, capsys, names) -> None:
    assert _asked(env, "setup", "--machines", *names) == 1
    assert "three different machines" in capsys.readouterr().out
    assert env.source.served == [] and AdvisorState.read(env.root).half is None


def test_two_names_of_one_node_are_refused(env, capsys) -> None:
    env.chain.peer_id = lambda name: "the-same-node"
    assert _asked(env, "setup", "--machines", *NAMES[:3]) == 1
    assert "three different machines" in capsys.readouterr().out
    assert AdvisorState.read(env.root).half is None


def test_the_setup_fetches_its_stage_leaves_the_desktop_and_names_the_next_machine(
    env, capsys
) -> None:
    assert _asked(env, "setup", "--machines", *NAMES[:3]) == 0
    out = capsys.readouterr().out
    assert env.engine.loaded_half == 1 and env.source.served == ["half1/w.bin", "common/tok.json"]
    assert env.system.sets == [] and "desktop" not in out
    assert "set up (stage 1," in out and "run the same command on mini-a." in out
    assert "half" not in out


def test_a_pair_becomes_a_chain_only_after_a_removal(env, capsys) -> None:
    assert _asked(env, "setup", "--half", "0", "--peer", "p", "--keep-desktop") == 0
    before = (env.root / "state.json").read_bytes()
    assert _asked(env, "setup", "--machines", *NAMES[:3]) == 1
    assert "Remove it first" in capsys.readouterr().out
    assert (env.root / "state.json").read_bytes() == before and env.engine.loaded_half == 0
    assert _asked(env, "remove") == 0
    assert _asked(env, "setup", "--machines", *NAMES[:3]) == 0


# ---- what the stages run ---------------------------------------------------------------------


def test_the_command_of_each_stage(tmp_path: Path) -> None:
    for name in ("link.key", "link.peers", "link.next"):
        (tmp_path / name).write_text("key")
    engine = ProcessAdvisorEngine(tmp_path, lambda: "10.0.0.9")
    engine.layout = MAC_CHAIN
    link = ["--link-key", str(tmp_path / "link.key"), "--link-peers", str(tmp_path / "link.peers")]
    behind = ["--next-link-peers", str(tmp_path / "link.next")]
    cuts, dial, listen = (
        ["--stage-cuts", "16,32"],
        ["--peer", "10.0.0.9:7611", "--up-wait", str(NEXT_WAIT_S)],
        ["--listen", "7611"],
    )
    wanted = [
        ["--layers", "0-15", *cuts, *dial, *link],
        ["--layers", "16-31", *cuts, *listen, *dial, *link, *behind],
        ["--layers", "32-47", *cuts, *listen, *link],
    ]
    for stage, words in enumerate(wanted):
        start = ["ragon-mac-stage", "--ckpt", str(Path("/m")), "--stage", str(stage)]
        assert engine.argv(Path("/m"), stage) == start + words
    assert GIVE_UP_S > 0  # setup hears the program say which stage is not there


def test_mac_setup_accepts_only_the_release_manifest(tmp_path, monkeypatch) -> None:
    monkeypatch.setattr(advisor_command, "sys", SimpleNamespace(platform="darwin"))
    config = tmp_path / "ragon.toml"
    config.write_text(ON)
    chain = AdvisorCommand.default_env(str(config)).chain
    assert chain is not None
    recorded = Path(__file__).parent / "fixtures" / "advisor" / "mac_chain_manifest.json"
    entries = [ManifestEntry(*row) for row in json.loads(recorded.read_text())]
    monkeypatch.setattr(chain.source, "manifest", lambda: entries)
    store = ModelStore(tmp_path, chain.manifest_sha256)
    for stage, expected in enumerate((106_390_811_518, 76_174_380_282, 76_174_380_282)):
        wanted = store.wanted(chain.source, stage)
        assert sum(entry.size for entry in wanted) == expected
        assert {"config.json", "generation_config.json", "tokenizer.json"} <= {
            entry.name for entry in wanted
        }
    entries.pop()
    with pytest.raises(ModelHashError, match="not the one pinned"):
        store.wanted(chain.source, 0)


def test_no_file_of_a_model_without_a_pinned_manifest_is_asked_for(env, capsys) -> None:
    env.chain.manifest_sha256 = None
    env.source.manifest = lambda: pytest.fail("the source was asked")
    assert _asked(env, "setup", "--machines", *NAMES[:3]) == 1
    assert "are not pinned in this build yet" in capsys.readouterr().out


def test_a_shard_goes_to_the_stage_that_has_its_layers() -> None:
    assert [MAC_CHAIN.stage_of(layer) for layer in (0, 15, 16, 31, 32, 47)] == [0, 0, 1, 1, 2, 2]
    assert [PAIR.stage_of(layer) for layer in (0, 23, 24, 44, 45)] == [0, 0, 1, 1, 1]
    source = HuggingFaceSource("r/m", fake_get, layout=MAC_CHAIN)
    halves = {entry.name: entry.half for entry in source.manifest()}
    assert halves["mixed.safetensors"] is None and halves["config.json"] is None


@pytest.mark.parametrize("stages", [2, 3])
def test_only_every_stage_of_one_setup_is_complete(stages: int) -> None:
    split = "/".join("abc"[:stages])
    good = [StageRecord(stage, "build", "manifest", split) for stage in range(stages)]
    assert StageRecord.complete(good) and StageRecord.complete(reversed(good))
    assert not StageRecord.complete(good[:-1])
    assert not StageRecord.complete([*good[:-1], None])
    assert not StageRecord.complete([*good[:-1], good[0]])
    assert not StageRecord.complete([*good[:-1], replace(good[-1], build="other")])
    assert not StageRecord.complete([])


@pytest.mark.parametrize(
    "machines",
    [
        "abc",
        [{"name": "a", "node": "b", "key": "c"}],
        [{"name": "a"}] * 3,
        [["a"]] * 3,
        [{"name": "a", "node": "b", "key": 3}] * 3,
    ],
)
def test_a_damaged_list_of_machines_is_a_damaged_record(tmp_path: Path, machines) -> None:
    text = json.dumps({"installed": True, "half": 0, "machines": machines})
    (tmp_path / "state.json").write_text(text)
    assert AdvisorState.read(tmp_path) == AdvisorState()
