"""`ragon-admin node power-cycle <node>`: switch a hung node's smart plug off and on again.

The recovery for a node at another site that no longer answers: the plug is the only thing left
to reach. The plug's own local API does the switching (`NodeShellyPlug`); how this machine reaches
the plug depends on where it is:

- **Direct:** the plug is on a network this machine is on, and the call is made from here.
- **Through a neighbour:** the plug is on the node's house LAN, which this machine cannot reach.
  Another paired node there (`via`) is on that LAN and on the overlay, and acts for it: the request
  `power-plug <plug name> <on|off|status>` goes over the pairing's forced command, and that node
  looks the name up in **its own** `node-power.json`. A sender can name only a plug the neighbour
  already knows, never a host.

Before it cuts power it checks that the node really does not answer (a power cut can lose a running
job or corrupt a file system); `--force` skips that. After switching on it waits for the node to
answer over the pairing again. The node's BIOS must be set to start on power restore, or the plug
turns the machine's mains on and nothing boots: tested once by hand before it is relied on.
"""

import contextlib
import hashlib
import json
import signal
import subprocess
import sys
import threading
import time
from collections.abc import Iterator
from typing import Any, Final

from dreamference.config.file_lock import FileLock
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_power_settings import NodePowerSettings
from dreamference.node.node_shelly_plug import NodeShellyPlug

ON: Final[str] = "on"
OFF: Final[str] = "off"
STATUS: Final[str] = "status"
ACTIONS: Final[tuple[str, ...]] = (ON, OFF, STATUS)
RESTORE_TRIES: Final[int] = 5
SERVE_ARGUMENTS: Final[int] = 2
OFF_SECONDS: Final[int] = 20
MIN_OFF_SECONDS: Final[int] = 5
WAIT_MINUTES: Final[int] = 10
POLL_SECONDS: Final[float] = 10.0
# How long a node may take to say it is there, and a neighbour to work a plug (longer than the
# plug's own HTTP limits, so a neighbour that is merely slow to reach the plug is waited for).
ANSWER_TIMEOUT_S: Final[float] = 30.0
PLUG_TIMEOUT_S: Final[float] = 60.0


def _say(line: str) -> None:
    """Prints one line; a terminal that is gone must not stop the plug being switched on."""
    with contextlib.suppress(OSError, ValueError):
        print(line, flush=True)


class NodePowerCycle:
    """Power-cycles a node through its plug."""

    # -- the plug's side (the machine that can reach it) ------------------------------------------

    @classmethod
    def act(cls, plug_name: str, action: str) -> dict[str, Any]:
        """Switches or reads one plug of this machine's own table.

        Args:
            plug_name: A name in `node-power.json`'s `plugs`.
            action: `on`, `off` or `status`.

        Returns:
            Dict[str, Any]: The plug's state after the action (`on`, `power_w`).

        Raises:
            KeyError: No such plug here.
            OSError: The plug did not answer or did not reach the asked state.
            ValueError: The action or the configuration is not acceptable.
        """
        if action not in ACTIONS:
            raise ValueError(f"{action!r} is not one of {', '.join(ACTIONS)}")
        entry = NodePowerSettings.load()["plugs"].get(plug_name)
        if entry is None:
            raise KeyError(plug_name)
        host, channel, generation = (
            str(entry.get("host", "")),
            int(entry.get("channel", 0)),
            int(entry.get("generation", 2)),
        )
        if action == STATUS:
            return NodeShellyPlug.state(host, channel, generation)
        return NodeShellyPlug.switch(host, action == ON, channel, generation)

    @classmethod
    def serve(cls, arguments: list[str]) -> int:
        """The forced command's `power-plug <plug name> <action>`: prints the state as one JSON line.

        Args:
            arguments: The plug's name and the action.

        Returns:
            int: 0 on success, 1 when the plug failed, 2 for a request that is not understood.
        """
        if len(arguments) != SERVE_ARGUMENTS:
            print("power-plug <plug name> <on|off|status>", file=sys.stderr)
            return 2
        try:
            print(json.dumps(cls.act(arguments[0], arguments[1])))
        except KeyError:
            print(f"no plug named {arguments[0]} on this node", file=sys.stderr)
            return 2
        except ValueError as error:
            print(str(error), file=sys.stderr)
            return 2
        except OSError as error:
            print(f"the plug failed: {error}", file=sys.stderr)
            return 1
        return 0

    # -- the sender's side ------------------------------------------------------------------------

    @classmethod
    def _plug(cls, node: str, plug: str, via: str | None, action: str) -> dict[str, Any]:
        """One plug action, direct or through the neighbour. Raises OSError with the reason."""
        if via is None:
            try:
                return cls.act(plug, action)
            except (KeyError, ValueError) as error:
                raise OSError(str(error)) from error
        record = NodePairing.find(via, browse=False)
        if record is None:
            raise OSError(f"{via} is not a paired node (`ragon-admin node add {via}`)")
        answer = NodePairing.run(record, f"power-plug {plug} {action}", timeout=PLUG_TIMEOUT_S)
        if answer.returncode != 0:
            raise OSError(
                (answer.stderr or answer.stdout).strip()[-200:] or f"{via} did not answer"
            )
        try:
            state = json.loads(answer.stdout.strip().splitlines()[-1])
        except (ValueError, IndexError) as error:
            raise OSError(f"{via} answered with something unreadable") from error
        return state if isinstance(state, dict) else {}

    @classmethod
    def _answers(cls, node: str) -> bool:
        record = NodePairing.find(node, browse=False)
        if record is None:
            return False
        try:
            return NodePairing.run(record, "info", timeout=ANSWER_TIMEOUT_S).returncode == 0
        except (OSError, subprocess.SubprocessError):
            return False

    @classmethod
    def _cut_and_restore(cls, node: str, plug: str, via: str | None, off_seconds: int) -> bool:
        """Reads the plug, turns it off, waits, and turns it on again; True once it is on.

        Once an `off` was sent, `on` is always tried (five times), even when the `off` reply was
        lost: the plug may be off, and a node left dark by this command is worse than a hung one.
        """
        try:
            before = cls._plug(node, plug, via, STATUS)
        except OSError as error:
            print(f"❌ The plug could not be reached: {error}")
            return False
        watts = before.get("power_w")
        print(
            f"🔌 {plug}: {'on' if before.get('on') else 'off'}"
            + (f", drawing {watts:.0f} W" if watts is not None else "")
        )
        print(f"⚡ Cutting the power for {off_seconds} s...", flush=True)
        with cls._only_one(plug, via) as alone:
            if not alone:
                print(f"❌ {plug} is already being power-cycled from here; nothing was done.")
                return False
            return cls._off_then_on(node, plug, via, off_seconds)

    @classmethod
    def _off_then_on(cls, node: str, plug: str, via: str | None, off_seconds: int) -> bool:
        """Sends `off`, waits and sends `on`, the latter also when something interrupts."""
        with cls._signals_interrupt():
            try:
                if not cls._cut(node, plug, via):
                    return False
                time.sleep(off_seconds)
                return cls._restore(node, plug, via)
            except BaseException:
                # Ctrl-C or a dropped session: the plug may be off, so `on` is still tried.
                with cls._signals_ignored():
                    cls._restore(node, plug, via)
                raise

    @classmethod
    @contextlib.contextmanager
    def _only_one(cls, plug: str, via: str | None) -> Iterator[bool]:
        """Holds this plug for one power cycle of this machine; yields False when another has it.

        A second cycle could cut the plug after the first one restored it, or restore it early.
        """
        # The relay itself, not the words for it: the neighbour's id, or the plug's address here.
        if via is not None:
            relay = [NodePowerSettings.identity(via), plug]
        else:
            entry = NodePowerSettings.load()["plugs"].get(plug)
            relay = [str(entry["host"]).lower(), entry.get("channel")] if entry else [plug]
        digest = hashlib.sha256(json.dumps([via is None, relay]).encode()).hexdigest()[:16]
        path = NodePowerSettings.path().with_name(f".node-power.{digest}.lock")
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("a") as handle:
            try:
                FileLock.lock(handle, wait=False)
            except BlockingIOError:
                yield False
                return
            yield True

    @classmethod
    @contextlib.contextmanager
    def _signals_ignored(cls) -> Iterator[None]:
        """Holds off a hang-up, termination or second Ctrl-C while the plug is switched back on."""
        numbers = cls._hangup_signals()
        if threading.current_thread() is threading.main_thread():
            numbers.append(signal.SIGINT)
        previous = {n: signal.signal(n, signal.SIG_IGN) for n in numbers}
        try:
            yield
        finally:
            for number, handler in previous.items():
                signal.signal(number, handler)

    @classmethod
    def _hangup_signals(cls) -> list[int]:
        """The signals that would end this process without unwinding it, where this platform has them.

        Empty outside the main thread, which alone may set a handler; one already ignored (`nohup`)
        stays ignored.
        """
        if threading.current_thread() is not threading.main_thread():
            return []
        numbers = [getattr(signal, name, None) for name in ("SIGHUP", "SIGTERM")]
        return [n for n in numbers if n is not None and signal.getsignal(n) != signal.SIG_IGN]

    @classmethod
    @contextlib.contextmanager
    def _signals_interrupt(cls) -> Iterator[None]:
        """Turns a hang-up or termination into `KeyboardInterrupt` while the block runs."""

        def interrupt(number: int, frame: object) -> None:
            raise KeyboardInterrupt

        previous = {n: signal.signal(n, interrupt) for n in cls._hangup_signals()}
        try:
            yield
        finally:
            for number, handler in previous.items():
                signal.signal(number, handler)

    @classmethod
    def _cut(cls, node: str, plug: str, via: str | None) -> bool:
        """Sends `off`; False when the plug still reports itself on."""
        try:
            still_on = bool(cls._plug(node, plug, via, OFF).get("on"))
        except OSError as error:
            # Also what a plug that took the command and stayed on raises: ask it again.
            try:
                still_on = bool(cls._plug(node, plug, via, STATUS).get("on"))
            except OSError:
                still_on = False
            if not still_on:
                print(
                    f"⚠️  The reply to 'off' was lost ({error}); making sure the plug is on again."
                )
        if still_on:
            _say("❌ The plug still reports itself on; nothing more was done.")
        return not still_on

    @classmethod
    def _restore(cls, node: str, plug: str, via: str | None) -> bool:
        """Sends `on`, up to RESTORE_TRIES times; True once the plug reports itself on."""
        for _ in range(RESTORE_TRIES):
            try:
                if cls._plug(node, plug, via, ON).get("on"):
                    return True
            except OSError as error:
                _say(f"⚠️  The plug did not take 'on' yet ({error}); trying again...")
            time.sleep(MIN_OFF_SECONDS)
        _say(
            f"❌ THE PLUG IS OFF and would not switch on: `ragon-admin node power-cycle {node} --force` "
            "or the plug's own button."
        )
        return False

    @classmethod
    def cycle(
        cls,
        node: str,
        off_seconds: int = OFF_SECONDS,
        force: bool = False,
        wait_minutes: int = WAIT_MINUTES,
    ) -> int:
        """Cuts the node's power, restores it, and waits for it to answer.

        Args:
            node: A paired node's name.
            off_seconds: How long the power stays off (at least 5).
            force: Cut power even though the node answers.
            wait_minutes: How long to wait for the node to answer afterwards.

        Returns:
            int: 0 when the node answers again, 1 otherwise, 3 when nothing is configured for it.
        """
        entry = NodePowerSettings.load()["nodes"].get(node)
        if entry is None:
            print(
                f"❌ No plug is set for {node}: ragon-admin node power-config node {node} --plug <name> [--via <node>]"
            )
            return 3
        plug, via = str(entry["plug"]), entry.get("via")
        if via and NodePowerSettings.identity(via) == NodePowerSettings.identity(node):
            # Saved by an earlier version; `set_node` refuses it now.
            print(
                f"❌ {node} cannot switch its own plug: once off it cannot switch it on again. "
                f"Set it again: ragon-admin node power-config node {node} --plug <name> [--via <node>]"
            )
            return 1
        off_seconds = max(MIN_OFF_SECONDS, off_seconds)
        if not force and cls._answers(node):
            print(
                f"❌ {node} answers over its pairing, so it is not hung. "
                "Cutting its power can lose a running job. Restart it from inside, or use --force."
            )
            return 1
        if not cls._cut_and_restore(node, plug, via, off_seconds):
            return 1
        print(
            f"✅ Power is back. Waiting up to {wait_minutes} min for {node} to answer...",
            flush=True,
        )
        deadline = time.monotonic() + wait_minutes * 60
        while time.monotonic() < deadline:
            if cls._answers(node):
                print(f"✅ {node} answers again.")
                return 0
            time.sleep(POLL_SECONDS)
        print(
            f"❌ {node} did not answer in {wait_minutes} min. The plug is on; if the machine stayed dark, "
            "its BIOS may not start on power restore (press its power button there)."
        )
        return 1
