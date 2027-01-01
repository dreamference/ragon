"""The two halves together: the shipped commands of two boxes, joined by the stage link and the pair ssh."""

import contextlib
import errno
import json
import os
import signal
import socket
import time
import urllib.request
from pathlib import Path
from types import SimpleNamespace

import pytest
from advisor_box import AdvisorBox, held_ports
from advisor_stage_peer import StagePeer, public_line, read_key, write_key
from test_advisor_real import _chat, needs_proc

pytestmark = needs_proc


@pytest.fixture
def boxes(tmp_path: Path):
    """Half 0 and half 1, paired and not set up."""
    homes = [tmp_path / name for name in ("box0", "box1")]
    for home in homes:
        key = AdvisorBox.key(home)
        key.parent.mkdir(parents=True)
        own = write_key(key)
        key.with_name(f"{key.name}.pub").write_text(f"{public_line(own)} me@box\n")
    with held_ports() as ports:
        pair = [AdvisorBox(homes[half], homes[1 - half], half, ports) for half in (0, 1)]
        for box in pair:
            box.write()
        yield pair
        for box in pair:
            box.run("remove")


def test_the_ports_of_a_pair_are_for_its_own_servers_only() -> None:
    with held_ports() as ports:
        for port in (*range(ports["link"], ports["link"] + 4), ports["front"]) * 2:  # set up twice
            with socket.socket() as another, pytest.raises(OSError, match="in use"):
                another.bind(("127.0.0.1", port))
            server = socket.create_server(("localhost", port))
            with server, socket.create_connection(("localhost", port), 5):
                pass


def test_ports_that_did_not_fit_are_given_back_at_once(monkeypatch: pytest.MonkeyPatch) -> None:
    """Four times the port after the drawn one is taken; the test then holds its five ports and no more."""
    with contextlib.ExitStack() as taken:
        tries: list[int] = []
        while len(tries) < 4:
            neighbour = taken.enter_context(socket.socket())
            neighbour.bind(("127.0.0.1", 0))
            candidate = socket.socket()
            candidate.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            try:
                candidate.bind(("127.0.0.1", neighbour.getsockname()[1] - 1))
            except OSError:
                candidate.close()
            else:
                # The candidate stays ours until held_ports tries it with SO_REUSEADDR.
                taken.enter_context(candidate)
                tries.append(candidate.getsockname()[1])
        drawn = iter(tries)

        class Drawn(socket.socket):
            def bind(self, address: tuple[str, int]) -> None:
                super().bind((address[0], address[1] or next(drawn, 0)))

        monkeypatch.setattr(socket, "socket", Drawn)
        before = len(list(Path("/dev/fd").iterdir()))
        with held_ports() as ports:
            assert next(drawn, None) is None
            assert ports["link"] not in tries
            assert len(list(Path("/dev/fd").iterdir())) == before + 5
        assert len(list(Path("/dev/fd").iterdir())) == before


def test_a_system_without_a_free_port_is_an_error_and_not_port_0(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    class Full(socket.socket):
        def bind(self, address: tuple[str, int]) -> None:
            if address[1] == 0 and len(drawn) == 1:
                raise OSError(errno.EADDRINUSE, "Address already in use")
            super().bind(address)
            if address[1] == 0:
                drawn.append(self.getsockname()[1])

    drawn: list[int] = []
    monkeypatch.setattr(socket, "socket", Full)
    with pytest.raises(OSError, match="in use"), held_ports():
        pass


def _wait_free(port: int) -> None:
    """Returns once nothing listens on `port`."""
    deadline = time.monotonic() + 10
    with contextlib.suppress(ConnectionRefusedError):
        while time.monotonic() < deadline:
            socket.create_connection(("localhost", port), 1).close()
            time.sleep(0.05)


def _state(box: AdvisorBox) -> str:
    """What `/v1/models` tells the launcher."""
    url = f"http://127.0.0.1:{box.ports['front']}/v1/models"
    timeout = max(10.0, float(str(box.traits.get("peer_probe_s", 2.0))) + 2.0)
    with urllib.request.urlopen(url, timeout=timeout) as reply:
        return json.load(reply)["data"][0]["state"]


def _verdicts(pair: list[AdvisorBox]) -> tuple[int, str, int]:
    """Every way to ask: half 0's status, its HTTP, and half 1's status through the peer request."""
    return pair[0].run("status").returncode, _state(pair[0]), pair[1].run("status").returncode


def test_two_boxes_of_one_setup_answer_and_a_lost_file_or_program_ends_that(boxes) -> None:
    for box in (boxes[1], boxes[0]):
        box.setup()
    assert _verdicts(boxes) == (0, "ready", 0), boxes[0].run("status").stdout
    assert _chat(f"http://127.0.0.1:{boxes[0].ports['front']}")[0] == 200
    for box in boxes:
        for path in (box.root / "model" / "mixed.safetensors", box.program):
            kept, mode = path.read_bytes(), path.stat().st_mode
            path.unlink()
            assert _verdicts(boxes) == (1, "loading", 1), f"half {box.half} without {path.name}"
            path.write_bytes(kept)
            path.chmod(mode)
    assert _verdicts(boxes) == (0, "ready", 0)


@pytest.mark.parametrize("taken", ["link", "front"])
def test_a_port_that_another_process_took_meanwhile_does_not_stop_the_setup(boxes, taken) -> None:
    """Bug #4030: a port that was free when the fixture picked it can be another process's by now."""
    picked = boxes[0].ports[taken]
    with socket.create_server(("localhost", picked)):
        for box in (boxes[1], boxes[0]):
            box.setup()
        assert _verdicts(boxes) == (0, "ready", 0)
        assert boxes[0].ports == boxes[1].ports and boxes[0].ports[taken] != picked


@pytest.mark.parametrize("half", [0, 1])
@pytest.mark.parametrize("said", ["the key name is already in use.", "port 1 is already in use."])
def test_a_setup_that_fails_for_another_reason_is_not_tried_at_another_port(
    boxes, monkeypatch: pytest.MonkeyPatch, half: int, said: str
) -> None:
    """Bug #4030: neither another "in use" nor a taken port in the log of an earlier start is this one's."""
    box, runs = boxes[half], []
    earlier = f"OSError: [Errno {errno.EADDRINUSE}] Address already in use\n"
    box.root.joinpath("engine.log").write_text(
        f"{earlier}port {box.ports['front']} is already in use. Stop the program that holds it\n"
    )

    def failing(*argv: str) -> SimpleNamespace:
        runs.append(argv)
        return SimpleNamespace(returncode=0 if len(runs) > 1 else 1, stdout=said, stderr="")

    ports = dict(box.ports)
    with monkeypatch.context() as patched:
        patched.setattr(box, "run", failing)
        with pytest.raises(AssertionError, match="already in use"):
            box.setup()
    assert len(runs) == 1 and box.ports == ports


@pytest.mark.parametrize("other", ["build", "manifest", "split"])
def test_two_halves_that_do_not_belong_together_are_not_healthy(boxes, other: str) -> None:
    boxes[1].write(other)
    for box in (boxes[1], boxes[0]):
        box.setup()
    assert _verdicts(boxes) == (1, "loading", 1)


@pytest.mark.parametrize("removed", [True, False])
def test_the_engines_link_check_in_the_place_of_half_1_is_not_a_healthy_pair(
    boxes, removed
) -> None:
    """`ragon-link-probe serve` holds the pinned key, speaks the link and has no model."""
    for box in (boxes[1], boxes[0]):
        box.setup()
    assert _verdicts(boxes)[:2] == (0, "ready")
    if removed:
        assert boxes[1].run("remove").returncode == 0
    else:  # its stage died and the setup is still recorded
        os.kill(int((boxes[1].root / "engine.pid").read_text().split()[0]), signal.SIGKILL)
        _wait_free(boxes[0].ports["link"])
    client = SimpleNamespace(path=AdvisorBox.key(boxes[0].home))
    key = read_key(AdvisorBox.key(boxes[1].home))
    responder = StagePeer(client, key=key, port=boxes[0].ports["link"])
    with contextlib.closing(responder):
        assert boxes[0].run("status").returncode == 1
        assert _state(boxes[0]) == "loading"
        assert responder.hellos  # it was asked, and it did reply


def test_two_boxes_set_up_as_the_same_half_are_not_healthy_and_do_not_ask_forever(boxes) -> None:
    with held_ports() as ports:
        boxes[0].half, boxes[0].ports = 1, ports
        boxes[0].write()
        for box in boxes:
            config = json.loads((box.home / "box.json").read_text())
            peer = ("b" * 32, "a" * 32)[box is boxes[1]]
            config["others"] = dict(zip([peer], config["others"].values(), strict=True))
            (box.home / "box.json").write_text(json.dumps(config))
            done = box.run("setup", "--half", "1", "--peer", peer, "--keep-desktop")
            assert done.returncode == 0, done.stdout
        assert [box.run("status").returncode for box in boxes] == [1, 1]
