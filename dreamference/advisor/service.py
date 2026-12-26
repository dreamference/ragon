"""Advisor setup, status, remove and the text-only switch."""

import contextlib
import subprocess
import sys
import uuid
from collections.abc import Callable
from pathlib import Path
from typing import Final

from dreamference.advisor.env import AdvisorEnv
from dreamference.advisor.http_constants import DEFAULT_PORT, HOST
from dreamference.advisor.installed_stage import InstalledStage
from dreamference.advisor.link import LinkMeasure
from dreamference.advisor.link_authorization import (
    ACCESS_STAYS,
    LEFT_OVER,
    NOT_ALLOWED,
    LinkAuthorization,
)
from dreamference.advisor.link_binding import (
    KEY_NAME,
    LINK_FILES,
    NEXT_NAME,
    PEERS_NAME,
    LinkBinding,
)
from dreamference.advisor.model_hash_error import ModelHashError
from dreamference.advisor.native_model_server import NATIVE_SERVER, NativeModelServer
from dreamference.advisor.native_node import WINDOWS_LATER
from dreamference.advisor.optional_output import OptionalOutput
from dreamference.advisor.own_stage import OwnStage
from dreamference.advisor.process_engine import LINK_PORT
from dreamference.advisor.registered_stage import RegisteredStage
from dreamference.advisor.serve_only import RECORD_HERE, UNREADABLE, AdvisorServeOnly
from dreamference.advisor.setup_signals import SetupSignals
from dreamference.advisor.setup_snapshot import SetupSnapshot
from dreamference.advisor.stage_layout import PAIR
from dreamference.advisor.stage_record import StageRecord
from dreamference.advisor.state import PEER_RE, AdvisorState
from dreamference.advisor.store import CHANGED, ModelStore
from dreamference.advisor.system import TEXT_TARGET
from dreamference.advisor.windows_pair_files import SERVES, STARTING, STOPPED, WindowsPairFiles
from dreamference.advisor.windows_service_manager import LINK_RULE, WindowsServiceManager

WINDOWS_DISABLED: Final = f"{WINDOWS_LATER} Nothing was changed."
_STOP: Final = "stop"
WINDOWS_SPLIT: Final = "24"  # the first layer of half 1 in the packed halves
WITHOUT_ADVICE: Final = "Sessions can continue without advice."

OFF_HINT = "ragon-admin advisor text-only off"
REMOVE_HINT = "ragon-admin advisor remove"
PURGE_LEFT: Final = (
    "❌ Advisor removed, but not all of the model could be deleted: {folder}. Close the programs that "
    f"use it, then run: {REMOVE_HINT} --purge"
)
REMOVE_FIRST: Final = (
    "Remove the current Advisor stage before changing its half, peer, or model directory."
)
MODEL_UNKNOWN: Final = (
    "The service of the Advisor stage was deleted before this removal, and with it the path of the "
    f"model folder: if another profile ran the setup, run {REMOVE_HINT} there too, which ends the "
    "access of the service's account to that folder."
)
PEER_CHANGED: Final = "the pairing with that node changed while this setup ran; run the setup again"
OTHER_KIND: Final = (
    "The Advisor set up on this machine has another number of machines. Remove it first: "
    f"{REMOVE_HINT}."
)
THREE_NAMES: Final = "Name three different machines, in the order of their stages."
CHAIN_OFF: Final = (
    "Advisor (Preview): set up here with three machines, but [features] advisor_mac_chain is off, so "
    f"no session asks it. To free its memory: {REMOVE_HINT}"
)
KEYS_FAILED: Final = "❌ The pair link keys could not be set up: {error}. Nothing was switched."
ENGINE_STAYS: Final = (
    "❌ Not everything could be put back: {problem}. The setup stays on record, and what it stopped stays "
    f"off, because the memory is not free. Run: {REMOVE_HINT}"
)
WAITING: Final = (
    "An earlier setup stopped {services}, and nobody saw it run again since. "
    f"`{REMOVE_HINT}` starts it again."
)
LOST: Final = (
    "The record of the earlier setup cannot be read, so what it stopped is not known. Once this machine "
    "has no half of the advisor model, `ragon-admin server start` starts the model server and "
    "`ragon-admin forge on` the code forge, if it had one."
)
LOST_DESKTOP: Final = (
    "A desktop that it turned off comes back with `sudo systemctl set-default graphical.target`."
)
CUT_OFF: Final = (
    f"A setup was cut off here, or one still runs. If none runs, `{REMOVE_HINT}` starts again what it "
    "stopped."
)
READINGS: Final = 2  # a service that was restarted or replaced during a reading is read once more
STEP_ERRORS = (RuntimeError, OSError, subprocess.SubprocessError)


DESKTOP_GOES: Final = (
    "An advisor machine serves the advisor model only, without a desktop session: from the next boot on "
    "it starts in text-only mode. `ragon-admin advisor remove` brings the desktop back."
)
PREVIEW_NOTE = (
    "Preview: the Advisor is on by default once set up and still being tuned; answers may be slow. "
    "Remove it any time: ragon-admin advisor remove."
)
CHAIN_NOTE: Final = (
    "Preview: sessions ask the Advisor while [features] advisor_mac_chain is on. It is still being "
    f"tuned; answers may be slow. Remove it any time: {REMOVE_HINT}."
)


class AdvisorService:
    """The product operations; every message goes through `say`."""

    def __init__(self, env: AdvisorEnv, say: Callable[[str], None] = print) -> None:
        """Binds the seams and the output line."""
        self.env = env
        self.say = say
        self.store = ModelStore(env.root, env.manifest_sha256)

    def setup(
        self,
        half: int,
        peer: str,
        keep_desktop: bool = False,
    ) -> int:
        """Measures the link, fetches the model, switches to text-only, loads the engine.

        Args:
            half: The local model stage.
            peer: The other stage's node name.
            keep_desktop: Keep the desktop loaded on Linux.

        Returns:
            int: 0 once this box's half listens; 1 when a step failed, with the boot target, the
                pairing's files and an earlier setup put back.
        """
        if self.env.windows:
            return self._windows_setup(half, peer)
        return self._set_up(half, [peer, ""] if half else ["", peer], keep_desktop)

    def setup_chain(self, machines: list[str]) -> int:
        """Sets up the stage of this machine out of three; the same command runs on each of them.

        Args:
            machines: The names or node ids of the three machines, in the order of their stages.

        Returns:
            int: As `setup`, and 1 on the machine of stage 0 while another stage does not answer; its
                own stage stays set up. A machine that is not one of the three stays as it is.
        """
        own = self.env.own_names()
        mine = [stage for stage, name in enumerate(machines) if name in own]
        if not mine:
            self.say(
                f"❌ This machine is none of {', '.join(machines)}, so it stays an ordinary node. "
                "Nothing was changed."
            )
            return 1
        if len(mine) > 1 or len(set(machines)) != len(machines):
            self.say(f"❌ {THREE_NAMES} Nothing was changed.")
            return 1
        here = mine[0]
        places = [name if stage != here else "" for stage, name in enumerate(machines)]
        return self._set_up(here, places, keep_desktop=True, own_name=machines[here])

    def _set_up(
        self, half: int, places: list[str], keep_desktop: bool, *, own_name: str = ""
    ) -> int:
        """Setup of stage `half`; `places` names the machine of every stage, "" for this one."""
        layout = self.env.layout
        if refusal := self._refusal(len(places)):
            self.say(f"❌ {refusal} Nothing was changed.")
            return 1
        beside = [places[each] for each in (half - 1, half + 1) if 0 <= each < layout.stages]
        prepared = self._fetch(half, beside) if keep_desktop or self._desktop_agreed() else None
        if prepared is None:
            return 1
        link, fetched = prepared
        machines = [{"name": name or own_name, "node": "", "key": ""} for name in places]
        try:  # the others are asked before the lock is taken
            for each, name in zip(machines, places, strict=True):
                if name:
                    each["node"] = self._peer_node(name)
                    each["key"] = self.env.keys.peer_public(each["node"] or name)
        except RuntimeError as error:
            self.say(KEYS_FAILED.format(error=error))
            return 1
        ids = [each["node"] for each in machines if each["node"]]
        if len(set(ids)) != len(ids):
            self.say(f"❌ {THREE_NAMES} Nothing was changed.")
            return 1
        # The engine dials the next stage; the last one dials nobody and is asked by the one before it.
        peer = machines[half + 1 if half + 1 < layout.stages else half - 1]
        with LinkAuthorization.lock(self.env.root):
            if not self._unchanged():
                return 1
            self._say_lost()
            state = AdvisorState.read(self.env.root)
            chain = machines if layout.stages > PAIR.stages else None
            state.begin_setup(half, peer["name"], peer["node"], link, chain)
            done = self._start(state, machines, keep_desktop, fetched)
        if not done and chain and half:
            self.say(f"Next, run the same command on {places[half - 1]}.")
        return done

    def _refusal(self, stages: int) -> str:
        """Why a setup with that many machines cannot start here; "" when it can."""
        recorded = AdvisorState.read(self.env.root)
        kept = stages if recorded.half is None else recorded.layout().stages
        if not stages == self.env.layout.stages == kept:
            return OTHER_KIND
        if missing := self.env.engine.unavailable():
            return f"The Advisor is not available on this box: {missing}."
        return RECORD_HERE if AdvisorServeOnly.holds_record() else ""

    def _desktop_agreed(self) -> bool:
        """Asks once, at a terminal, before the desktop goes off; a script that runs setup has decided."""
        if not sys.stdin.isatty() or self.env.system.default_target() == TEXT_TARGET:
            return True
        self.say(DESKTOP_GOES)
        with contextlib.suppress(EOFError):
            if input("Go on? [y/N] ").strip().lower() in ("y", "yes"):
                return True
        self.say("Nothing was changed. With --keep-desktop, setup leaves the desktop on.")
        return False

    def _peer_node(self, peer: str) -> str:
        """The id of the paired node `peer`; asked again under the lock, as pairings change.

        Raises:
            RuntimeError: It is not paired, or no host key is pinned for it.
        """
        return self.env.peer_id(peer) if self.env.peer_id else ""

    def _fetch(self, half: int, beside: list[str]) -> tuple[str, int] | None:
        """The measured links and the number of files fetched; None when a step refused.

        Args:
            half: The stage of this machine.
            beside: The machines that its stage is linked with.
        """
        links = []
        for peer in beside:
            reading = self.env.probe.measure(peer)
            refusal = LinkMeasure.refusal(reading)
            if refusal:
                self.say(f"❌ The link to {peer} is not good enough for the Advisor: {refusal}.")
                return None
            links.append(f"{reading.rtt_ms:.1f} ms, {reading.mbit_s:.0f} Mbit/s")
        try:
            fetched = self.store.fetch(self.env.source, half, self.say)
        except ModelHashError as error:
            self.say(f"❌ Model download refused: {error}. Nothing was kept.")
            return None
        except STEP_ERRORS as error:
            self.say(f"❌ The model could not be fetched: {error}. Nothing was switched.")
            return None
        return "; ".join(links), len(fetched)

    def _unchanged(self) -> bool:
        """Whether the fetched files are still here; asked under the lock that a purge takes too."""
        if self.store.intact():
            return True
        self.say(f"❌ Advisor setup failed: {CHANGED}. Nothing was switched.")
        return False

    def _say_model(self, half: int, fetched: int) -> None:
        what = f"fetched {fetched} file(s)" if fetched else "already here, hashes match"
        self.say(f"Model {self.env.layout.called(half)}: {what}.")

    def _start(
        self,
        state: AdvisorState,
        machines: list[dict[str, str]],
        keep_desktop: bool,
        fetched: int,
    ) -> int:
        try:
            for stage, each in enumerate(machines):
                if stage != state.half and self._peer_node(each["name"]) != each["node"]:
                    raise RuntimeError(PEER_CHANGED)
            own = self.env.keys.private_key().read_bytes()
            before = SetupSnapshot.take(self.env.root, None if keep_desktop else self.env.system)
        except RuntimeError as error:
            self.say(KEYS_FAILED.format(error=error))
            return 1
        self._say_model(state.half or 0, fetched)
        state.installed = False  # until this half listens
        state.files, state.manifest = self.store.inventory(), self.env.manifest_sha256 or ""
        state.build, state.split = self.env.engine.identity()
        with SetupSignals() as signals:
            try:
                try:
                    self._bring_up(state, own, [each["key"] for each in machines], keep_desktop)
                finally:
                    signals.hold_off()
            except BaseException as error:
                with OptionalOutput.of_this_program():
                    self._undo(before, error, state)
                if isinstance(error, STEP_ERRORS):
                    return 1
                raise
        done = f"set up ({self.env.layout.called(state.half)}, link {state.link})"
        if state.machines:
            return self._chain_set_up(state, done)
        self.say(f"✅ Advisor is {done}.")
        self.say(PREVIEW_NOTE)
        return 0

    def _chain_set_up(self, state: AdvisorState, done: str) -> int:
        """Says what this machine's setup achieved: only stage 0, the last one, can see the whole."""
        if state.half:
            self.say(f"✅ This machine is {done}. The Advisor needs the other stages too.")
            return 0
        if not self.env.engine.healthy():
            self.say(f"❌ This machine is {done}, but the Advisor does not answer yet:")
            self._say_stages(state)
            self.say("Run the same command on that machine, then on those before it.")
            return 1
        self.say(f"✅ Advisor is {done}.")
        self.say(CHAIN_NOTE)
        return 0

    def _say_stages(self, state: AdvisorState) -> None:
        """Says of each stage, by the name of its machine, whether it answers."""
        found = self.env.engine.stages()
        wanted = StageRecord(state.half or 0, state.build, state.manifest, state.split)
        for stage, machine in enumerate(state.machines):
            here = " (this machine)" if stage == state.half else ""
            self.say(
                f"stage {stage} {machine['name']}{here}: {self._answer(found.get(stage), wanted)}"
            )

    def _bring_up(
        self, state: AdvisorState, own: bytes, keys: list[str], keep_desktop: bool
    ) -> None:
        """Every step that changes this box; `_undo` reverses them. `keys` has a key per stage."""
        root, engine, half = self.env.root, self.env.engine, state.half or 0
        # A running stage keeps its old pin in memory. Stop it before replacing that pin.
        engine.unload()
        root.mkdir(parents=True, exist_ok=True, mode=0o700)
        SetupSnapshot.write_private(root / KEY_NAME, own)
        # `link.peers` has the key of the stage before this one. Stage 0 has none before it: the next one's.
        SetupSnapshot.write_private(
            root / PEERS_NAME, f"{keys[half - 1 if half else 1]}\n".encode()
        )
        (root / NEXT_NAME).unlink(missing_ok=True)
        if 0 < half < len(keys) - 1:
            SetupSnapshot.write_private(root / NEXT_NAME, f"{keys[half + 1]}\n".encode())
        if not self.env.layout.text_only:
            pass  # a Mac has no boot target to change
        elif keep_desktop:
            self.say("The desktop stays loaded; the Advisor has less memory to work with.")
        else:
            self._text_only(state, on=True)
        state.write(root)  # the engine reads the peer from here
        AdvisorServeOnly(root, self.say).turn_off(state)  # the model needs their memory
        self._load(half)
        state.url, state.ca_file = engine.endpoint()
        LinkBinding.write(root, state.peer, state.url, state.ca_file)
        state.installed = True
        state.write(root)

    def _load(self, half: int) -> None:
        """Loads this machine's part of the model, unless a model server holds the memory.

        Raises:
            RuntimeError: A model server still runs, or nobody can tell.
        """
        AdvisorServeOnly(self.env.root, self.say).refuse_beside_a_server()
        self.say(
            f"Starting {self.env.layout.called(half)}; loading the model can take some minutes."
        )
        self.env.engine.load(self.store.dir, half)

    def _undo(self, before: SetupSnapshot, error: BaseException, failed: AdvisorState) -> None:
        """Puts this box back as it was before a setup that failed, an earlier engine included.

        An engine that does not stop still holds the memory, so then nothing else is put back: the
        record stays for `advisor remove`, and keeps every model server off until that worked.
        """
        self.say(f"❌ Advisor setup failed: {str(error) or type(error).__name__}.")
        try:
            self.env.engine.unload()
        except STEP_ERRORS as problem:
            self.say(ENGINE_STAYS.format(problem=problem))
            return
        steps: list[Callable[[], None]] = [
            lambda: before.restore_files(failed),
            lambda: before.restore_target(self.env.system),
            AdvisorServeOnly(self.env.root, self.say).turn_on_again,
        ]
        half = before.state.half
        if before.state.installed and half is not None:
            steps.append(lambda: self._load(half))
        clean = True
        for step in steps:
            try:
                step()
            except STEP_ERRORS as problem:
                clean = False
                self.say(f"❌ Not everything could be put back: {problem}. Run: {REMOVE_HINT}")
        if clean:
            self.say(
                "The boot target, the pairing files and any earlier setup are as they were before. "
                "The downloaded model is kept."
            )

    def _text_only(self, state: AdvisorState, on: bool) -> None:
        system = self.env.system
        if on:
            current = system.default_target()
            if current == TEXT_TARGET:
                self.say("This box already starts in text-only mode.")
                return
            state.previous_target = current
            state.write(
                self.env.root
            )  # recorded before the switch, so a later failure can still be undone
            try:
                system.set_default_target(TEXT_TARGET)
            except Exception:
                state.previous_target = None
                state.write(self.env.root)
                raise
            self.say(
                "This box now starts in text-only mode (no desktop) so the Advisor can use its "
                f"memory. It takes effect at the next boot. To undo: {OFF_HINT}"
            )
        elif state.previous_target:
            system.set_default_target(state.previous_target)
            state.previous_target = None
            self.say("The desktop will load again at the next boot.")
        else:
            self.say("Nothing to undo: this box was text-only before the Advisor.")

    def text_only(self, on: bool) -> int:
        """Switches the box to text-only (`on`) or back; records what it changed."""
        if self.env.windows:
            self.say(
                "The Advisor text-only setting is available on systemd hosts."
                if self.env.windows_pair_enabled
                else WINDOWS_DISABLED
            )
            return 1
        with LinkAuthorization.lock(self.env.root):  # a setup or remove writes the same record
            if AdvisorState.damaged(self.env.root):
                self.say(f"❌ {UNREADABLE}")
                return 1
            state = AdvisorState.read(self.env.root)
            self._text_only(state, on=on)
            state.write(self.env.root)
        return 0

    def status(self) -> int:
        """Prints the state. 0 healthy, 1 not answering or the model not whole, 3 not set up."""
        if self.env.windows:
            return self._windows_status()
        state = AdvisorState.read(self.env.root)
        if not state.installed:
            return self._not_set_up(self.env.engine.unavailable())
        if state.machines:
            return self._chain_status(state)
        healthy = self.env.engine.healthy()
        lost = "" if healthy else self.env.engine.unavailable()
        try:
            text_only: bool | None = self.env.system.default_target() == TEXT_TARGET
        except (OSError, subprocess.SubprocessError):
            text_only = None  # status must not need systemctl
        self.say(f"Advisor (Preview): half {state.half}, peer {state.peer}, link {state.link}")
        self.say(f"engine: {'answering' if healthy else 'NOT answering'}{lost and f': {lost}'}")
        whole = self._say_files(state)
        self.say(
            f"text-only: {'unknown (systemctl did not answer)' if text_only is None else 'yes' if text_only else 'no'}"
        )
        self._say_services()
        return 0 if healthy and whole else 1

    def _say_services(self) -> None:
        """Says which other services of this machine are off, and which run all the same."""
        off, running = AdvisorServeOnly(self.env.root).status()
        self.say(f"off here: {off}")
        if running:
            self.say(
                f"still running: {running} (`ragon-admin server start` stops what is not needed)"
            )

    def _chain_status(self, state: AdvisorState) -> int:
        """Prints each stage by the name of its machine; asks no other machine while the switch is off."""
        if self.env.chain is None:
            self.say(CHAIN_OFF)
            return 1
        layout = state.layout()
        self.say(f"Advisor (Preview): {layout.called(state.half)}, link {state.link}")
        self._say_stages(state)
        healthy = self.env.engine.healthy()
        self.say(f"engine: {'answering' if healthy else 'NOT answering'}")
        whole = self._say_files(state)
        self._say_services()
        if healthy and whole:
            return 0
        self.say(WITHOUT_ADVICE)
        return 1

    @staticmethod
    def _answer(record: StageRecord | None, wanted: StageRecord) -> str:
        if record is None:
            return "not answering"
        return "answering" if record.matches(wanted) else "set up differently; run its setup again"

    def _say_files(self, state: AdvisorState) -> bool:
        """Says whether the model files that setup recorded are here, whole, and what to do if not."""
        whole = self.store.holds(state.files)
        model = "present" if whole else "incomplete" if self.store.present() else "missing"
        self.say(f"model: {model} ({self.store.size_bytes()} bytes)")
        if foreign := self.store.foreign(state.files):
            self.say(f"Move what is not the model's out of {self.store.dir}: {', '.join(foreign)}")
        elif not whole:
            self.say("Run the setup again: it downloads only what is missing.")
        return whole

    def _not_set_up(self, missing: str = "") -> int:
        how = "Run: ragon-admin advisor setup --half {0,1} --peer NAME"
        if self.env.windows and not self.env.windows_pair_enabled:
            how = WINDOWS_LATER
        self.say(
            f"Advisor (Preview): not available on this box: {missing}."
            if missing
            else f"Advisor (Preview): not set up. {how}"
        )
        if self.env.chain is not None:
            self.say("With three Macs, on each of them: ragon-admin advisor setup --machines A B C")
        if self.store.present():
            self.say("model: present (kept from an earlier setup)")
        if not self.env.windows:
            self._say_unfinished()
        if OwnStage(self.env.root, self.env.windows_service).left_over():
            self.say(LEFT_OVER)
        return 3

    def _say_unfinished(self) -> None:
        """Says what a setup or a removal that was cut off left behind, and what ends it."""
        others = AdvisorServeOnly(self.env.root)
        if AdvisorState.damaged(self.env.root):
            self.say(UNREADABLE)
        elif others.on(self.env.root):
            self.say(CUT_OFF)
        elif services := others.waiting():
            self.say(WAITING.format(services=services))

    def remove(self, purge: bool = False) -> int:
        """Unloads the engine, undoes the switch it made, keeps the model unless `purge`."""
        if self._windows_has_none():
            self.say(WINDOWS_DISABLED)
            return 0
        with LinkAuthorization.lock(self.env.root) as box_held:
            return self._remove(purge, box_held=box_held)

    def _remove(self, purge: bool, *, box_held: bool) -> int:
        state = AdvisorState.read(self.env.root)
        if self.env.windows:
            return self._windows_remove(state, purge, box_held=box_held)
        self._say_lost()
        self.env.engine.unload()
        if state.previous_target:
            self._text_only(state, on=False)
        return self._forget(state, purge)

    def _say_lost(self) -> None:
        """Before a record that cannot be read is replaced: says what nobody can put back from it."""
        if AdvisorState.damaged(self.env.root):
            self.say(f"⚠️  {LOST}")
            if self.env.layout.text_only:
                self.say(LOST_DESKTOP)

    def _forget(self, state: AdvisorState, purge: bool) -> int:
        """Records that nothing is set up here; deletes the model with `purge`.

        Returns:
            int: 0; 1 when a purge left some of the model.
        """
        for name in LINK_FILES:
            (self.env.root / name).unlink(missing_ok=True)
        state.forget_setup()
        state.write(self.env.root)
        gone = not purge or self.store.purge()
        if not gone:
            self.say(PURGE_LEFT.format(folder=self.store.dir))
        elif purge:
            self.say("✅ Advisor removed; the model was deleted.")
        else:
            self.say("✅ Advisor removed; the model is kept (delete it with --purge).")
        AdvisorServeOnly(self.env.root, self.say).turn_on_again()
        return 0 if gone else 1

    def _windows_setup(self, half: int, peer: str) -> int:
        """Setup of a Windows stage: the service manager runs it, not this program's engine.

        What may refuse is asked first, without the lock, because opening the lock of the box makes
        its folder and closes it to others. It is asked again under the lock, then the peer and the
        download come without the lock, and then all of it a last time under the lock that lasts
        until the stage has started. This box offers its
        half before it asks the peer: each of the two boxes needs the other's key, so the first of
        the two setups ends at the peer that offers nothing yet and is run again after the second.
        """
        root = self.env.root
        try:
            manager = self._windows_manager(peer)
            self._windows_setup_allowed(manager, half, peer)
            with LinkAuthorization.lock(root, installing=True):
                peer_node, _ = self._windows_setup_allowed(manager, half, peer)
                WindowsPairFiles(manager).offer(self.env.keys.own_public())
            prepared = self._fetch(half, [peer])
            if prepared is None:
                return 1
            link, fetched = prepared
            peer_key = self.env.keys.peer_public(peer_node or peer)
            with LinkAuthorization.lock(root, installing=True):
                if not self._unchanged():
                    return 1
                self._say_model(half, fetched)
                now, registered = self._windows_setup_allowed(manager, half, peer)
                if now != peer_node:
                    raise ValueError(PEER_CHANGED)
                state = AdvisorState.read(root)
                state.begin_setup(half, peer, peer_node, link)
                state.files = self.store.inventory()
                state.manifest = self.env.stage_manifest or self.env.manifest_sha256 or ""
                self._register_windows_stage(manager, state, peer_key, registered)
                self._start_windows_stage(state, registered)
        except (RuntimeError, OSError, ValueError) as error:
            self.say(f"❌ {error} {WITHOUT_ADVICE}")
            return 1
        self.say(f"✅ Advisor is set up (half {half}, link {link}).")
        self.say(PREVIEW_NOTE)
        return 0

    def _start_windows_stage(self, state: AdvisorState, registered: bool) -> None:
        """Stop the native model before starting the stage registered under the box lock."""
        others = AdvisorServeOnly(self.env.root, self.say)
        checked = False
        with SetupSignals() as signals:
            try:
                if NativeModelServer.here():
                    others.turn_off(state)
                    others.refuse_beside_a_server()
                checked = True
                if self.windows_control("start"):
                    raise OSError("The Windows Advisor stage did not start.")
            except BaseException:
                signals.hold_off()
                undo = not checked or NATIVE_SERVER in state.services_off
                if undo and not registered:
                    self._undo_new_windows_stage(state)
                raise

    def _undo_new_windows_stage(self, state: AdvisorState) -> None:
        """Remove the new stage before its displaced model server can restart."""
        with OptionalOutput.of_this_program():
            self._windows_remove(state, False, box_held=True)

    def _windows_manager(self, peer: str) -> WindowsServiceManager:
        """The service manager, once all that needs no look at the box allows a setup.

        Raises:
            ValueError: The preview is off, or `peer` is no name.
        """
        manager = self.env.windows_service
        if not self.env.windows_pair_enabled or manager is None:
            raise ValueError(WINDOWS_DISABLED)
        if not PEER_RE.fullmatch(peer):
            raise ValueError("Invalid Advisor peer name.")
        return manager

    def _windows_setup_allowed(
        self, manager: WindowsServiceManager, half: int, peer: str
    ) -> tuple[str, bool]:
        """Checks the registration, the programs, the pairing and who may read the model folder.

        It only reads. What it allowed without the lock is asked again under the lock.

        Returns:
            tuple[str, bool]: The peer's node id, and whether this profile's own stage is registered.

        Raises:
            RuntimeError: The peer is not paired.
            OSError: The service manager did not answer, the node has no stage program, or the model
                folder has an entry for the service that setup did not write like this.
            ValueError: The registered stage is not this setup's.
        """
        stage = OwnStage(self.env.root, manager)
        if stage.registered and not stage.ours():
            raise ValueError(self._not_ours(stage))
        manager.programs()
        node = self._peer_node(peer)
        if stage.registered:
            wanted = (half, peer, node, stage.model)  # it may read another folder than ours
            state = stage.state
            if wanted != (state.half, state.peer, state.peer_node, stage.registered.model):
                raise ValueError(REMOVE_FIRST)
        manager.check_model_access(self.store.dir.resolve())
        return node, stage.registered is not None

    def _register_windows_stage(
        self, manager: WindowsServiceManager, state: AdvisorState, peer_key: str, registered: bool
    ) -> None:
        """Records how a removal finds the stage, registers it if it is a new one, and hands it its files.

        The record has the setup's id and the peer's id and key before the service exists. The
        service's account exists only from the registration on, so all that is granted to it comes
        after that, each time: a setup that was cut off there is completed by the next. A stage
        that runs keeps what it read when it started, so it is stopped before any of that changes:
        a setup that ends half way then leaves none running on what is no longer there.

        Raises:
            RuntimeError: The pairing's key could not be read.
            OSError: A step failed.
        """
        root, model, half = self.env.root, self.store.dir, state.half or 0
        host, engine = manager.programs()
        own = self.env.keys.private_key().read_bytes()
        if not registered:
            state.setup_id = uuid.uuid4().hex
        whole = InstalledStage(root, str(engine)).record() is not None
        state.program, state.split = str(engine), WINDOWS_SPLIT
        state.build = InstalledStage(root, state.program).build()
        pair = WindowsPairFiles(manager)
        if registered and not (whole and pair.has_stage(state, own, peer_key)):
            manager.stop()
        state.url = f"http://{HOST}:{DEFAULT_PORT}" if half == 0 else ""
        root.mkdir(parents=True, exist_ok=True, mode=0o700)
        SetupSnapshot.write_private(root / KEY_NAME, own)
        SetupSnapshot.write_private(root / PEERS_NAME, f"{peer_key}\n".encode())
        LinkBinding.write(root, state.peer, state.url, "")
        state.write(root)
        if not registered:
            self._install_windows_stage(manager, state, host)
        manager.grant_model_access(model.resolve())
        pair.stage(state, own, peer_key)
        if half == 1:
            self.say(
                f"Setup opens TCP port {LINK_PORT} in the Windows firewall for the other computer: "
                f"incoming, for {engine.name} only, on private and domain networks (rule "
                f"{LINK_RULE}). ragon-admin advisor remove closes it again."
            )
            manager.open_link_port(engine, LINK_PORT)
        state.installed = True
        state.write(root)

    def _install_windows_stage(
        self, manager: WindowsServiceManager, state: AdvisorState, host: Path
    ) -> None:
        """Registers the stage, or takes back all that this box has of the setup.

        The model folder is left as it is then: its access is granted only after the registration.

        Raises:
            OSError: It is not registered.
        """
        model = self.store.dir
        try:
            manager.install(host, model, state.half or 0, state.peer, state.setup_id)
        except OSError as error:
            try:
                manager.uninstall(
                    RegisteredStage(state.setup_id, model.resolve(), Path(state.program)),
                    granted=False,
                )
            except OSError as left:
                raise OSError(
                    f"{error} The setup could not be undone: {left} Run {REMOVE_HINT}."
                ) from error
            for name in LINK_FILES:
                (self.env.root / name).unlink(missing_ok=True)
            state.forget_setup()
            state.write(self.env.root)
            raise

    def _windows_has_none(self, *, stopping: bool = False) -> bool:
        """Whether this is a Windows box with the preview off and nothing here to stop or to remove.

        Then the command does not take the lock, which makes files. The box's folder, a lock file and a
        record that names no setup prove nothing: they outlive a removal.

        Args:
            stopping: Only a registered stage and an open offer count, for a stop ends nothing else.

        Raises:
            OSError: The service manager did not answer, or only an administrator can tell.
        """
        manager = self.env.windows_service
        if not self.env.windows or self.env.windows_pair_enabled or manager is None:
            return False
        if manager.exists() or (not stopping and self._profile_has_parts()):
            return False
        try:
            return not (manager.offers() if stopping else manager.has_folders())
        except PermissionError as error:
            raise OSError(f"{WINDOWS_LATER} {NOT_ALLOWED}") from error

    def _profile_has_parts(self) -> bool:
        """Whether this profile keeps something of a setup that a removal ends or deletes."""
        root = self.env.root
        state = AdvisorState.read(root)
        return (
            AdvisorState.damaged(root)
            or state.installed
            or state.half is not None
            or bool(state.setup_id or state.services_off)
            or any((root / name).exists() for name in LINK_FILES)
            or self.store.present()
        )

    def windows_control(self, operation: str) -> int:
        """Run a local Windows service action, allowing stop with the preview disabled.

        A start offers the half to the paired peer; a stop with the preview disabled ends the offer,
        also one that has no stage.
        """
        manager = self.env.windows_service
        if manager is None or (operation != _STOP and not self.env.windows_pair_enabled):
            self.say(f"{WINDOWS_DISABLED} {WITHOUT_ADVICE}")
            return 1
        actions = {"start": manager.start, _STOP: manager.stop, "restart": manager.restart}
        try:
            if self._windows_has_none(stopping=True):
                self.say(f"{WINDOWS_DISABLED} {WITHOUT_ADVICE}")
                return 1
            with LinkAuthorization.lock(self.env.root):
                stage = OwnStage(self.env.root, manager)
                only_offer = not self.env.windows_pair_enabled and not stage.registered
                refusal = self._not_ours(stage) if stage.registered and not stage.ours() else ""
                if (not stage.registered and not only_offer) or (
                    operation != _STOP and not refusal and not stage.state.installed
                ):
                    refusal = "Set up the Windows Advisor stage first."
                if refusal:
                    self.say(f"{refusal} {WITHOUT_ADVICE}")
                    return 1
                if operation != _STOP and NativeModelServer.here():
                    AdvisorServeOnly(self.env.root, self.say).refuse_beside_a_server()
                if operation != _STOP:
                    self._offer_to_peer(manager)
                if not only_offer:
                    actions[operation]()
                if not self.env.windows_pair_enabled:
                    manager.withdraw()
        except OSError as error:
            self.say(f"❌ {error} {WITHOUT_ADVICE}")
            return 1
        self.say(f"Windows Advisor stage: {operation} complete.")
        return 0

    def _offer_to_peer(self, manager: WindowsServiceManager) -> None:
        """Lets the other half's key ask how this one is.

        Raises:
            OSError: A key could not be read, or the offer not be written.
        """
        from dreamference.node.node_serve import NodeServe

        try:
            peer = NodeServe.key_tag((self.env.root / PEERS_NAME).read_text("utf-8"))
            own = self.env.keys.own_public()
        except (RuntimeError, IndexError, UnicodeError) as error:
            raise OSError(f"The keys of the pair could not be read: {error}") from error
        pair = WindowsPairFiles(manager)
        pair.offer(own, peer)
        pair.health_file()

    @staticmethod
    def _not_ours(stage: OwnStage) -> str:
        """Why the registered service is left alone, and what replaces it."""
        why = (
            "was set up from another profile"
            if stage.anothers()
            else "has no matching record in this profile"
        )
        return (
            f"The registered Windows Advisor stage {why}, so it was left as it is. To replace it, run "
            f"{REMOVE_HINT} and then the setup again."
        )

    def _windows_status(self) -> int:
        manager = self.env.windows_service
        assert manager is not None
        try:
            for _ in range(READINGS):
                stage = OwnStage(self.env.root, manager)
                if not stage.registered:
                    return self._not_set_up()
                if not stage.ours():
                    self.say(f"{self._not_ours(stage)} {WITHOUT_ADVICE}")
                    return 1
                start = manager.running_start()
                whole = InstalledStage(self.env.root, stage.state.program).record()
                pair = WindowsPairFiles(manager)
                said = pair.health(stage.state, start) if start else (STOPPED, "")
                # What was read is of one setup and one start only if both are still the same.
                if (
                    OwnStage(self.env.root, manager).registered == stage.registered
                    and manager.running_start() == start
                ):
                    return self._say_windows(stage.state, start != "", said, whole is not None)
        except OSError as error:
            self.say(f"❌ {error} {WITHOUT_ADVICE}")
            return 1
        self.say(
            f"The Windows Advisor stage was restarted or replaced meanwhile. Ask again. "
            f"{WITHOUT_ADVICE}"
        )
        return 1

    def _say_windows(
        self, state: AdvisorState, running: bool, said: tuple[str, str], whole: bool
    ) -> int:
        """Says how this profile's own stage is, and what it knows of the other; 0 when it serves whole."""
        if state.installed:
            self.say(f"Advisor (Preview): stage {state.half}, peer {state.peer}, link {state.link}")
        self.say(f"Windows service: {'running' if running else 'unavailable'}.")
        half, (health, why) = state.half or 0, said
        serves = health in SERVES[half]
        self.say(f"Stage {half} on this box: {self._health(health, why, half)}.")
        if half == 0:
            other = "connected" if serves else "not connected"
        else:
            other = "`ragon-admin advisor status` there says how it is"
        self.say(f"Stage {1 - half} on {state.peer}: {other}.")
        if self._say_files(state) and not whole:
            self.say(
                "The stage program is missing or is not the one that setup recorded. Run the setup again."
            )
        if serves and whole:
            return 0
        self.say(WITHOUT_ADVICE)
        return 1

    @staticmethod
    def _health(health: str, why: str, half: int) -> str:
        words = {
            "up": "ready, and connected to the other half",
            "listening": "ready, and waiting for stage 0",
            "down": "loaded, but without the other half"
            if half == 0
            else "ready, and waiting for stage 0",
            "loaded": "loaded, and connecting to the other half",
            "loading": "loading the model",
            STARTING: "starting",
            STOPPED: "not running",
        }
        text = words.get(health, "not known")
        return f"{text} ({why})" if why else text

    def _windows_remove(self, state: AdvisorState, purge: bool, *, box_held: bool) -> int:
        manager = self.env.windows_service
        assert manager is not None
        # The one command that needs no proof: a person asked for the stage of this box to go. Without
        # the lock of the box none was registered, so one that is by now is another setup's.
        setup_id = None if box_held else state.setup_id
        own = RegisteredStage(setup_id, self.store.dir.resolve(), Path(state.program))
        lost = state.half is None and manager.lost()
        if folder := manager.uninstall(own):
            self.say(f"⚠️  {ACCESS_STAYS.format(folder=folder)}")
        if lost:
            self.say(f"⚠️  {MODEL_UNKNOWN}")
        return self._forget(state, purge)
