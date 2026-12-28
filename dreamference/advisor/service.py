"""Advisor setup, status, remove and the text-only switch."""

import contextlib
import subprocess
import sys
import uuid
from collections.abc import Callable, Iterator
from dataclasses import replace
from pathlib import Path
from typing import Final

from dreamference.advisor.draft_check import SWITCH as DRAFTS_SWITCH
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
from dreamference.advisor.model_changed_error import ModelChangedError
from dreamference.advisor.model_hash_error import ModelHashError
from dreamference.advisor.native_model_server import NATIVE_SERVER, NativeModelServer
from dreamference.advisor.native_node import WINDOWS_LATER
from dreamference.advisor.optional_output import OptionalOutput
from dreamference.advisor.own_stage import OwnStage
from dreamference.advisor.pair_settings import WEIGHTS_SWITCH, PairSettings
from dreamference.advisor.process_engine import LINK_PORT
from dreamference.advisor.registered_stage import RegisteredStage
from dreamference.advisor.serve_only import RECORD_HERE, UNREADABLE, AdvisorServeOnly
from dreamference.advisor.setup_signals import SetupSignals
from dreamference.advisor.setup_snapshot import SetupSnapshot
from dreamference.advisor.stage_layout import MAC_CHAIN, PAIR
from dreamference.advisor.stage_record import StageRecord
from dreamference.advisor.stage_refused_error import StageRefusedError
from dreamference.advisor.state import PEER_RE, AdvisorState
from dreamference.advisor.store import ModelStore
from dreamference.advisor.system import TEXT_TARGET
from dreamference.advisor.what_stays import WhatStays
from dreamference.advisor.windows_pair_files import SERVES, STARTING, STOPPED, WindowsPairFiles
from dreamference.advisor.windows_service_manager import LINK_RULE, WindowsServiceManager
from dreamference.advisor.windows_stage_load import WindowsStageLoad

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
PURGE_REFUSED: Final = (
    "❌ Nothing was removed: a setup that may be running cannot be told that its model goes: "
    "{error}. Without --purge the Advisor is removed and the model is kept."
)
PURGE_NOT_BEGUN: Final = (
    "❌ Advisor removed, but the model was kept: a setup that may be running cannot be told that it "
    "goes: {error}."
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
NOT_STARTED: Final = (
    "❌ Advisor setup failed: {error}. The stage was not started. " + WITHOUT_ADVICE
)
STAGE_STOPPED: Final = "The stage is stopped again, so nothing is set up on this box."
STAGE_GONE: Final = "No stage is registered on this box, so nothing is set up on it."
STAGE_RUNS: Final = (
    "❌ The stage still runs: {error} Nothing is recorded as set up on this box. Run: "
    + REMOVE_HINT
)
STAGE_UNKNOWN: Final = (
    "❌ Whether the stage still runs is not known: {error} Nothing is recorded as set up on this box. "
    "Run: " + REMOVE_HINT
)
NOT_FINISHED: Final = "The setup of this stage did not finish. Run the setup again."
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
LOST_MAC: Final = (
    "The record of the earlier setup cannot be read, so what it stopped is not known. Once this Mac has no "
    "part of the advisor model, `sudo ragon server start` starts its model server."
)
LOST_DESKTOP: Final = (
    "A desktop that it turned off comes back with `sudo systemctl set-default graphical.target`."
)
CUT_OFF: Final = (
    f"A setup was cut off here, or one still runs. If none runs, `{REMOVE_HINT}` starts again what it "
    "stopped."
)
NOT_HERE: Final = "{switch} is on, but it is for two DGX Spark only: no {what} here."
KEPT: Final = (
    "{switch} is {now} now; the pair keeps its {what} until the setup has run again on both."
)
READINGS: Final = 2  # a service that was restarted or replaced during a reading is read once more
STEP_ERRORS = (RuntimeError, OSError, subprocess.SubprocessError)
WINDOWS_ERRORS = (RuntimeError, OSError, ValueError)


DESKTOP_GOES: Final = (
    "An advisor machine serves the advisor model only, without a desktop session: from the next boot on "
    "it starts in text-only mode. `ragon-admin advisor remove` brings the desktop back."
)
PAIR_NOTE: Final = f"The Advisor is on by default once set up. Remove it any time: {REMOVE_HINT}."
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
        if env.layout.stages == MAC_CHAIN.stages:
            home = f"{Path.home()}/"
            self.say = lambda line: say(line.replace(home, "~/"))
        else:
            self.say = say
        self.store = ModelStore(env.root, env.manifest_sha256)

    @property
    def _pair_title(self) -> str:
        """The release label shown by the pair status command."""
        return "Advisor" if self.env.out_of_preview else "Advisor (Preview)"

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
            int: 0 once this box's half listens; 1 when a step failed. Elsewhere than on Windows the
                boot target, the pairing's files and an earlier setup are put back then. On Windows
                a setup that failed after its first change leaves nothing set up, its stage stopped.
        """
        with self._what_stays_is_told():
            if self.env.windows:
                return self._windows_setup(half, peer)
            return self._set_up(half, [peer, ""] if half else ["", peer], keep_desktop)

    @contextlib.contextmanager
    def _what_stays_is_told(self) -> Iterator[None]:
        """Ends a setup that got as far as the model folder with the list of what stays."""
        try:
            yield
        finally:
            if self.store.used:
                with (
                    OptionalOutput.of_this_program()
                ):  # the session may be gone: nothing ends there
                    self._say_what_stays()

    def _say_what_stays(self) -> None:
        """Names every entry that the Advisor has on this box now."""
        box = WindowsServiceManager.machine_path if self.env.windows else None
        for line in WhatStays(self.env.root, self.store.dir, box).lines():
            self.say(line)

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
        with self._what_stays_is_told():
            return self._set_up(here, places, keep_desktop=True, own_name=machines[here])

    def _set_up(
        self, half: int, places: list[str], keep_desktop: bool, *, own_name: str = ""
    ) -> int:
        """Setup of stage `half`; `places` names the machine of every stage, "" for this one."""
        layout = self.env.layout
        if refusal := self._refusal(len(places)) or self._no_administrator():
            self.say(f"❌ {refusal} Nothing was changed.")
            return 1
        beside = [places[each] for each in (half - 1, half + 1) if 0 <= each < layout.stages]
        prepared = self._prepare(half, beside) if keep_desktop or self._desktop_agreed() else None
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
        with NativeModelServer.administrator_kept(), LinkAuthorization.lock(self.env.root):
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
        if self.env.draft and (why := self.env.engine.cannot_draft(None, 0)):
            return why
        if self.env.weights and (why := self.env.engine.cannot_hold_8bit()):
            return why
        return RECORD_HERE if AdvisorServeOnly.holds_record() else ""

    def _prepare(self, half: int, beside: list[str]) -> tuple[str, int] | None:
        """As `_fetch`, and asks for the administrator again: sudo forgets one during a long download."""
        prepared = self._fetch(half, beside)
        if prepared and (refusal := self._no_administrator()):
            self.say(f"❌ {refusal} Nothing was switched; the downloaded model is kept.")
            return None
        return prepared

    def _no_administrator(self) -> str:
        """Why the model server of an installed Mac cannot give way here, or ""; may ask for a password."""
        root = self.env.root
        if AdvisorServeOnly.on(root) and NativeModelServer.has_hold(root):
            return ""  # it gave way to the earlier setup
        # The folder may still come: this sudo call carries no path, and `hold` looks again.
        return NativeModelServer.folder_refusal(root, may_come=True) or self._refused_by_sudo()

    @staticmethod
    def _refused_by_sudo() -> str:
        try:
            NativeModelServer.ask_administrator()
        except STEP_ERRORS as error:
            return str(error)
        return ""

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

    def _fetch(
        self, half: int, beside: list[str], before: Callable[[], None] = lambda: None
    ) -> tuple[str, int] | None:
        """The measured links and the number of files fetched; None when a step refused.

        Args:
            half: The stage of this machine.
            beside: The machines that its stage is linked with.
            before: Runs before the first change of the model folder, if there is one to make.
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
            fetched = self.store.fetch(self.env.source, half, self.say, before)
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
        changed = ModelChangedError(self.store.dir)
        self.say(f"❌ Advisor setup failed: {changed}. Nothing was switched.")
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
        if not self._unchanged():  # the steps above took their time
            return 1
        state.draft, state.weights = self.env.draft, self.env.weights
        if why := self._cannot_start(state):
            self.say(f"❌ {why} Nothing was switched.")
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
        self._say_needed(state)
        self.say(PAIR_NOTE if self.env.out_of_preview else PREVIEW_NOTE)
        return 0

    def _say_needed(self, state: AdvisorState) -> None:
        """Says which switches the other half needs too, and what they cost."""
        self._say_not_here()
        if state.draft:
            on = PairSettings.drafts(state.draft)
            self.say(f"Drafts are {on}. The other half needs {DRAFTS_SWITCH} too.")
        if state.weights:
            form = PairSettings.weights(state.weights)
            self.say(f"The weights are {form}. The other half needs {WEIGHTS_SWITCH} too.")
            self.say("The first reading of a long prompt is slower with them.")

    def _cannot_start(self, state: AdvisorState) -> str:
        """Why the engine could not serve this half, asked before anything is switched, or ""."""
        engine, half = self.env.engine, state.half or 0
        if state.draft and (why := engine.cannot_draft(self.store.dir, half)):
            return why
        taken = engine.port_refusal(half)
        return f"Advisor setup failed: {taken}" if taken else ""

    def _chain_set_up(self, state: AdvisorState, done: str) -> int:
        """Says what this machine's setup achieved: only stage 0, the last one, can see the whole."""
        self._say_not_here()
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
        wanted = StageRecord(state.half or 0, state.build, state.manifest, state.split, state.draft)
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
        self._load(half, judge=bool(state.draft) and half == 0)  # half 1 loads now, as it is set up
        state.url, state.ca_file = engine.endpoint()
        LinkBinding.write(root, state.peer, state.url, state.ca_file)
        state.installed = True
        state.write(root)

    def _load(self, half: int, judge: bool = False) -> None:
        """Loads this machine's part of the model, unless a model server holds the memory.

        Never with files that nobody verified: the folder is proved before the load, and again
        after it, for an exchange during the load means that what it read was not verified.

        Args:
            half: Which part.
            judge: Whether the engine first says that the drafts fit. No question is taken until then,
                as each would start a second program beside the one that judges the memory.

        Raises:
            RuntimeError: A model server still runs, or nobody can tell; or the model is not the
                verified one; or the drafts do not fit.
        """
        AdvisorServeOnly(self.env.root, self.say).refuse_beside_a_server()
        self.say(
            f"Starting {self.env.layout.called(half)}; loading the model can take some minutes."
        )
        self.store.require_intact()
        if judge:
            self.say("Asking the engine whether the drafts fit in this machine's memory.")
            self.env.engine.admit_drafts(self.store.dir)
        self.env.engine.load(self.store.dir, half)
        try:
            self.store.require_intact()
        except ModelChangedError:
            with contextlib.suppress(*STEP_ERRORS):
                self.env.engine.unload()  # it must not go on running on what nobody verified
            raise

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
        self.say(f"{self._pair_title}: half {state.half}, peer {state.peer}, link {state.link}")
        self.say(f"engine: {'answering' if healthy else 'NOT answering'}{lost and f': {lost}'}")
        self._say_settings(state, healthy)
        whole = self._say_files(state)
        self.say(
            f"text-only: {'unknown (systemctl did not answer)' if text_only is None else 'yes' if text_only else 'no'}"
        )
        self._say_services()
        return 0 if healthy and whole else 1

    def _say_settings(self, state: AdvisorState, healthy: bool) -> None:
        """Says this half's drafts and weights, what a switch would change, and whether the halves differ."""
        self.say(f"drafts: {PairSettings.drafts(state.draft)}")
        if state.draft != self.env.draft:
            now = "on" if self.env.draft else "off"
            self.say(KEPT.format(switch=DRAFTS_SWITCH, now=now, what="drafts"))
        self.say(f"weights: {PairSettings.weights(state.weights)}")
        if state.weights != self.env.weights:
            now = "on" if self.env.weights else "off"
            self.say(KEPT.format(switch=WEIGHTS_SWITCH, now=now, what="weights"))
        self._say_not_here()
        other = None if healthy else self.env.engine.stages().get(1 - (state.half or 0))
        if differ := PairSettings.difference(state, other):
            self.say(differ)

    def _say_not_here(self) -> None:
        """Says so when a switch is on where only two DGX Spark have what it is for."""
        if self.env.drafts and not self.env.draft:
            self.say(NOT_HERE.format(switch=DRAFTS_SWITCH, what="drafts"))
        if self.env.eight_bit and not self.env.weights:
            self.say(NOT_HERE.format(switch=WEIGHTS_SWITCH, what="8-bit weights"))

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
        self._say_not_here()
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
            f"{self._pair_title}: not available on this box: {missing}."
            if missing
            else f"{self._pair_title}: not set up. {how}"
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
        if self.windows_has_none():
            self.say(WINDOWS_DISABLED)
            return 0
        held = NativeModelServer.has_hold(self.env.root)
        off = NATIVE_SERVER in AdvisorState.read(self.env.root).services_off
        if (held or off) and (refusal := self._refused_by_sudo()):
            self.say(f"❌ {refusal} Nothing was changed.")
            return 1
        with (
            NativeModelServer.administrator_kept(),
            LinkAuthorization.lock(self.env.root) as box_held,
        ):
            if purge:
                try:
                    self.store.announce_purge()
                except OSError as error:
                    self.say(PURGE_REFUSED.format(error=error))
                    return 1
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
            self.say(f"⚠️  {LOST_MAC if NativeModelServer.installed_mac() else LOST}")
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
        gone = self._purge() if purge else True
        if not purge:
            self.say("✅ Advisor removed; the model is kept (delete it with --purge).")
        AdvisorServeOnly(self.env.root, self.say).turn_on_again()
        self._say_what_stays()
        return 0 if gone else 1

    def _purge(self) -> bool:
        """Deletes the model and says how that ended; False when some of it is left."""
        try:
            gone = self.store.purge(self.say)
        except OSError as error:
            self.say(PURGE_NOT_BEGUN.format(error=error))
            return False
        self.say(
            "✅ Advisor removed; the model was deleted."
            if gone
            else PURGE_LEFT.format(folder=self.store.dir)
        )
        return gone

    def _windows_setup(self, half: int, peer: str) -> int:
        """Setup of a Windows stage: the service manager runs it, not this program's engine.

        What may refuse is asked first, without the lock, because opening the lock of the box makes
        its folder and closes it to others. It is asked again under the lock, then the peer and the
        download come without the lock, and then all of it a last time under the lock that lasts
        until the stage has started. This box offers its
        half before it asks the peer: each of the two boxes needs the other's key, so the first of
        the two setups ends at the peer that offers nothing yet and is run again after the second.

        One rule holds for a setup over an earlier one: the record says that nothing is set up before
        the first step that changes anything, and says otherwise only after the load is proved.
        """
        try:
            started = self._windows_setup_steps(half, peer)
        except ModelChangedError as error:
            started = None
            self.say(NOT_STARTED.format(error=error))
        except WINDOWS_ERRORS as error:
            started = None
            self.say(f"❌ {error} {WITHOUT_ADVICE}")
        if started is None:  # an earlier stage may run on; whether it still counts is said here
            state = AdvisorState.read(self.env.root)
            if state.half is not None and not state.installed:
                self.say(NOT_FINISHED)
        return 0 if started else 1

    def _windows_setup_steps(self, half: int, peer: str) -> bool | None:
        """The steps of the setup; what refuses one of them raises, or has said why.

        Returns:
            bool | None: Whether the stage was started and has loaded; None when it did not get as
                far as the stage.
        """
        root = self.env.root
        manager = self._windows_manager(peer)
        if not self._model_folder_can_be_looked_at():
            return None
        self._windows_setup_allowed(manager, half, peer)
        with LinkAuthorization.lock(root, installing=True):
            peer_node, _ = self._windows_setup_allowed(manager, half, peer)
            pair, own = WindowsPairFiles(manager), self.env.keys.own_public()
            if not (AdvisorState.read(root).installed and pair.offers(own)):
                self._nothing_is_set_up()
                pair.offer(own)
        prepared = self._fetch(half, [peer], self._nothing_is_set_up)
        if prepared is None:
            return None
        link, fetched = prepared
        peer_key = self.env.keys.peer_public(peer_node or peer)
        with LinkAuthorization.lock(root, installing=True):
            if not self._unchanged():
                return None
            self._say_model(half, fetched)
            now, registered = self._windows_setup_allowed(manager, half, peer)
            if now != peer_node:
                raise ValueError(PEER_CHANGED)
            state = AdvisorState.read(root)
            state.begin_setup(half, peer, peer_node, link)
            state.files = self.store.inventory()
            state.manifest = self.env.stage_manifest or self.env.manifest_sha256 or ""
            self.store.require_intact()
            keep = registered and self._stage_may_run_on(state, manager, peer_key)
            self._nothing_is_set_up()
            state.installed = False
            if self._start_windows_stage(manager, state, peer_key, registered, keep=keep):
                return False
        self.say(f"✅ Advisor is set up (half {half}, link {link}).")
        self._say_not_here()
        self.say(PREVIEW_NOTE)
        return True

    def _model_folder_can_be_looked_at(self) -> bool:
        """Whether the system lets this program look at the model folder; it says why if not.

        A folder that was exchanged for one the system does not trust (WinError 448) is refused at
        the first look; the refusal is told like the one of a download, and what stays is listed.
        """
        try:
            self.store.dir.resolve()
            self.store.dir.is_dir()
        except OSError as error:
            self.store.used = True  # the list of what stays is told, as after a fetch
            self.say(f"❌ The model could not be fetched: {error}. Nothing was switched.")
            return False
        return True

    def _nothing_is_set_up(self) -> None:
        """Writes it into the record of an earlier setup, of which nothing else changes.

        Raises:
            OSError: It could not be written, so the setup may change nothing.
        """
        root = self.env.root
        with LinkAuthorization.lock(root):
            state = AdvisorState.read(root)
            if state.installed:
                state.installed = False
                state.write(root)

    def _stage_may_run_on(
        self, state: AdvisorState, manager: WindowsServiceManager, peer_key: str
    ) -> bool:
        """Whether the registered stage was proved to load just what this setup would start.

        Only a finished setup proves that. The record of any other one, or of one that had to replace
        a file that the stage may have read, says by now that nothing is set up.

        Raises:
            RuntimeError: The pairing's key could not be read.
        """
        root = self.env.root
        _, engine = manager.programs()
        before = InstalledStage(root, str(engine)).record()
        if before is None or before.manifest != state.manifest:
            return False
        new = replace(state, build=before.build, split=WINDOWS_SPLIT, program=str(engine))
        own = self.env.keys.private_key().read_bytes()
        return WindowsPairFiles(manager).has_stage(new, own, peer_key)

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

    def _start_windows_stage(
        self,
        manager: WindowsServiceManager,
        state: AdvisorState,
        peer_key: str,
        registered: bool,
        *,
        keep: bool,
    ) -> int:
        """Registers and starts the stage, and waits until it has loaded the verified model alone.

        The model is held from the start on and looked at once more after the load. The record says
        that nothing is set up until all of that is proved, so a setup that is killed leaves no other
        word. Whatever else ends it, the stage is stopped: the error of a stop or a start does not
        tell whether the service manager had accepted it.

        Args:
            manager: Has the service.
            state: What to record.
            peer_key: The public key of the other half's node.
            registered: This profile's stage is registered already.
            keep: Let that one run on, as it would read the same again.

        Returns:
            int: 0; 1 when a step failed, which it then has said.
        """
        ran: list[str] = []  # gets a word once the native model server is out of the way
        made = False
        with SetupSignals() as signals:
            try:
                self._register_windows_stage(manager, state, peer_key, registered, keep=keep)
                made = True  # a failure before is of the registration, which has undone its own
                self._start_and_prove(manager, state, ran)
                state.installed = True
                state.write(self.env.root)
            except BaseException as error:
                signals.hold_off()
                self._end_windows_setup(manager, state, error)
                if made and not registered and (not ran or NATIVE_SERVER in state.services_off):
                    self._undo_new_windows_stage(state)
                if isinstance(error, WINDOWS_ERRORS):
                    return 1
                raise
        self.say("The stage has loaded its half of the model.")
        return 0

    def _start_and_prove(
        self, manager: WindowsServiceManager, state: AdvisorState, ran: list[str]
    ) -> None:
        """Stops the native model server, starts the stage, and waits until it has loaded the model.

        The folder is held from the first change on and looked at right before the start and again
        after the load, so what the service read is what was verified.

        Args:
            manager: Has the service.
            state: What the setup records; the stop of a native server goes on it.
            ran: Gets a word once the native server is out of the way.

        Raises:
            RuntimeError: A model server still runs, or the stage did not load the model.
            OSError: The service manager refused.
            ModelChangedError: The model is not the verified one any more.
        """
        others = AdvisorServeOnly(self.env.root, self.say)
        with self.store.held():
            if NativeModelServer.here():
                others.turn_off(state)  # on record before it is stopped
                others.refuse_beside_a_server()
            ran.append("checked")
            self._act_on_windows_stage(manager, "start", self.store.require_intact)
            self.say("The stage loads its half of the model; that can take some minutes.")
            WindowsStageLoad(manager, state).wait()
            self.store.require_intact()

    def _undo_new_windows_stage(self, state: AdvisorState) -> None:
        """Remove the new stage before its displaced model server can restart."""
        with OptionalOutput.of_this_program():
            self._windows_remove(state, False, box_held=True)

    def _end_windows_setup(
        self, manager: WindowsServiceManager, state: AdvisorState, error: BaseException
    ) -> None:
        """Says why the setup failed, stops its stage, and says what is left of it."""
        why = "it was interrupted" if isinstance(error, KeyboardInterrupt) else str(error)
        self.say(f"❌ Advisor setup failed: {(why or type(error).__name__).rstrip('.')}.")
        try:
            if state.installed:  # the interruption came as this was being written
                state.installed = False
                state.write(self.env.root)
        except OSError as problem:
            self.say(f"❌ Not everything could be put back: {problem}. Run: {REMOVE_HINT}")
        self.say(f"{self._stop_own_windows_stage(manager)} {WITHOUT_ADVICE}")

    def _stop_own_windows_stage(self, manager: WindowsServiceManager) -> str:
        """Stops the stage of this profile's setup and no other; what the user has to know of it."""
        try:
            stage = OwnStage(self.env.root, manager)
            if not stage.registered:
                return STAGE_GONE
            if not stage.ours():
                return self._not_ours(stage)
            manager.stop()
        except OSError as problem:
            try:
                runs = manager.running_start() != ""
            except OSError:
                runs = False
            return (STAGE_RUNS if runs else STAGE_UNKNOWN).format(error=problem)
        return STAGE_STOPPED

    def _register_windows_stage(
        self,
        manager: WindowsServiceManager,
        state: AdvisorState,
        peer_key: str,
        registered: bool,
        *,
        keep: bool,
    ) -> None:
        """Records how a removal finds the stage, registers it if it is a new one, and hands it its files.

        The record has the setup's id and the peer's id and key before the service exists. The
        service's account exists only from the registration on, so all that is granted to it comes
        after that, each time: a setup that was cut off there is completed by the next. A stage
        that runs keeps what it read when it started, so it is stopped before any of that changes:
        a setup that ends half way then leaves none running on what is no longer there. The caller
        has recorded before that nothing is set up.

        Args:
            manager: Has the service.
            state: What to record.
            peer_key: The public key of the other half's node.
            registered: This profile's stage is registered already.
            keep: Let that one run on.

        Raises:
            RuntimeError: The pairing's key could not be read.
            OSError: A step failed.
            ModelChangedError: The model is not the verified one any more.
        """
        root, half = self.env.root, state.half or 0
        host, engine = manager.programs()
        own = self.env.keys.private_key().read_bytes()
        if not registered:
            state.setup_id = uuid.uuid4().hex
        state.program, state.split = str(engine), WINDOWS_SPLIT
        state.build = InstalledStage(root, state.program).build()
        if registered and not keep:
            manager.stop()
            state.write(root)
        state.url = f"http://{HOST}:{DEFAULT_PORT}" if half == 0 else ""
        root.mkdir(parents=True, exist_ok=True, mode=0o700)
        SetupSnapshot.write_private(root / KEY_NAME, own)
        SetupSnapshot.write_private(root / PEERS_NAME, f"{peer_key}\n".encode())
        LinkBinding.write(root, state.peer, state.url, "")
        state.write(root)
        with self.store.held() as model:  # else the account could get another folder
            if not registered:
                self._install_windows_stage(manager, state, host, model)
            manager.grant_model_access(model)
        WindowsPairFiles(manager).stage(state, own, peer_key)
        if half == 1:
            self.say(
                f"Setup opens TCP port {LINK_PORT} in the Windows firewall for the other computer: "
                f"incoming, for {engine.name} only, on private and domain networks (rule "
                f"{LINK_RULE}). ragon-admin advisor remove closes it again."
            )
            manager.open_link_port(engine, LINK_PORT)
        self.store.require_intact()

    def _install_windows_stage(
        self, manager: WindowsServiceManager, state: AdvisorState, host: Path, model: Path
    ) -> None:
        """Registers the stage, or takes back all that this box has of the setup.

        The model folder is left as it is then: its access is granted only after the registration.

        Raises:
            OSError: It is not registered.
        """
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

    def windows_has_none(self, *, stopping: bool = False) -> bool:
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
        try:
            self._act_on_windows_stage(manager, operation)
        except StageRefusedError as error:
            self.say(f"{error} {WITHOUT_ADVICE}")
            return 1
        except OSError as error:
            self.say(f"❌ {error} {WITHOUT_ADVICE}")
            return 1
        return 0

    def _act_on_windows_stage(
        self,
        manager: WindowsServiceManager,
        operation: str,
        last_look: Callable[[], None] | None = None,
    ) -> None:
        """Starts, stops or restarts this profile's own stage.

        Args:
            manager: Has the service.
            operation: The action.
            last_look: Of a setup: asked right before the action, and may refuse it with its error.
                Without one the stage must be set up already.

        Raises:
            StageRefusedError: The stage is not this profile's, or is not set up.
            OSError: The service manager refused or did not answer.
        """
        actions = {"start": manager.start, _STOP: manager.stop, "restart": manager.restart}
        if self.windows_has_none(stopping=True):
            raise StageRefusedError(WINDOWS_DISABLED)
        with LinkAuthorization.lock(self.env.root):
            stage = OwnStage(self.env.root, manager)
            only_offer = not self.env.windows_pair_enabled and not stage.registered
            if stage.registered and not stage.ours():
                raise StageRefusedError(self._not_ours(stage))
            ready = stage.state.installed or operation == _STOP or last_look is not None
            if (not stage.registered and not only_offer) or not ready:
                raise StageRefusedError("Set up the Windows Advisor stage first.")
            if operation != _STOP and NativeModelServer.here():
                AdvisorServeOnly(self.env.root, self.say).refuse_beside_a_server()
            if operation != _STOP:
                self._offer_to_peer(manager)
            if last_look:
                last_look()
            if not only_offer:
                actions[operation]()
            if not self.env.windows_pair_enabled:
                manager.withdraw()
        self.say(f"Windows Advisor stage: {operation} complete.")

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
        self._say_not_here()
        half, (health, why) = state.half or 0, said
        serves = health in SERVES[half]
        self.say(f"Stage {half} on this box: {self._health(health, why, half)}.")
        if half == 0:
            other = "connected" if serves else "not connected"
        else:
            other = "`ragon-admin advisor status` there says how it is"
        self.say(f"Stage {1 - half} on {state.peer}: {other}.")
        files = self._say_files(state)
        if not state.installed:
            self.say(NOT_FINISHED)
        elif files and not whole:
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
