"""Advisor setup, status, remove and the text-only switch."""

import subprocess
from collections.abc import Callable
from pathlib import Path
from typing import Final

from dreamference.advisor.env import AdvisorEnv
from dreamference.advisor.link import LinkMeasure
from dreamference.advisor.model_hash_error import ModelHashError
from dreamference.advisor.state import AdvisorState
from dreamference.advisor.store import ModelStore
from dreamference.advisor.system import TEXT_TARGET

WINDOWS_DISABLED: Final = "Enable [features] advisor_windows_pair for Windows Advisor Preview."
WITHOUT_ADVICE: Final = "Sessions can continue without advice."

OFF_HINT = "ragon-admin advisor text-only off"


PREVIEW_NOTE = (
    "Preview: the Advisor is on by default once set up and still being tuned; answers may be slow. "
    "Remove it any time: ragon-admin advisor remove."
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
        *,
        service_executable: Path | None = None,
    ) -> int:
        """Measures the link, fetches this half, switches to text-only, loads the engine.

        Args:
            half: The local model stage.
            peer: The other stage's node name.
            keep_desktop: Keep the desktop loaded on Linux.
            service_executable: The provisioned Windows SCM-aware stage host for a new installation.

        Returns:
            0 on success, or 1 when a step failed.
        """
        state = AdvisorState.read(self.env.root)
        if self.env.windows:
            refusal = self._windows_setup_refusal(state, half, peer, service_executable)
            if refusal:
                self.say(refusal)
                return 1
        reading = self.env.probe.measure(peer)
        refusal = LinkMeasure.refusal(reading)
        if refusal:
            self.say(f"❌ The link to {peer} is not good enough for the Advisor: {refusal}.")
            return 1
        link = f"{reading.rtt_ms:.1f} ms, {reading.mbit_s:.0f} Mbit/s"
        try:
            fetched = self.store.fetch(self.env.source, half)
        except ModelHashError as error:
            self.say(f"❌ Model download refused: {error}. Nothing was kept.")
            return 1
        what = f"fetched {len(fetched)} file(s)" if fetched else "already here, hashes match"
        self.say(f"Model half {half}: {what}.")
        state.half, state.peer, state.link = half, peer, link
        if self.env.windows:
            if self._start_windows_setup(state, service_executable, half, peer):
                return 1
        else:
            if keep_desktop:
                self.say("The desktop stays loaded; the Advisor has less memory to work with.")
            else:
                self._text_only(state, on=True)
            self.env.engine.load(self.store.dir, half)
        state.installed = True
        state.write(self.env.root)
        self.say(f"✅ Advisor is set up (half {half}, link {link}).")
        self.say(PREVIEW_NOTE)
        return 0

    def _windows_setup_refusal(
        self, state: AdvisorState, half: int, peer: str, executable: Path | None
    ) -> str | None:
        if self.env.windows_service is None:
            return f"{WINDOWS_DISABLED} {WITHOUT_ADVICE}"
        if state.installed and (state.half != half or state.peer != peer):
            return "Remove the current Advisor stage before changing its half or peer."
        if not state.installed and executable is None:
            return "Supply the provisioned Advisor stage host with --service-executable."
        return None

    def _start_windows_setup(
        self, state: AdvisorState, executable: Path | None, half: int, peer: str
    ) -> int:
        if (
            not state.installed
            and executable is not None
            and self._install_windows(state, executable, half, peer)
        ):
            return 1
        return self.windows_control("start")

    def _install_windows(self, state: AdvisorState, executable: Path, half: int, peer: str) -> int:
        manager = self.env.windows_service
        assert manager is not None
        try:
            manager.install(executable, self.store.dir, half, peer)
        except (OSError, ValueError) as error:
            self.say(f"❌ {error} {WITHOUT_ADVICE}")
            return 1
        state.installed = True
        try:
            state.write(self.env.root)
        except OSError:
            manager.uninstall()
            raise
        return 0

    def _windows_disabled(self) -> int:
        self.say(f"{WINDOWS_DISABLED} {WITHOUT_ADVICE}")
        return 1

    def windows_control(self, operation: str) -> int:
        """Run an enabled Windows service action for the installed local stage."""
        manager = self.env.windows_service
        if manager is None:
            return self._windows_disabled()
        state = AdvisorState.read(self.env.root)
        if not state.installed:
            self.say(f"Set up the Windows Advisor stage first. {WITHOUT_ADVICE}")
            return 1
        actions = {"start": manager.start, "stop": manager.stop, "restart": manager.restart}
        try:
            actions[operation]()
        except OSError as error:
            self.say(f"❌ Advisor stage {state.half}: {error} {WITHOUT_ADVICE}")
            return 1
        self.say(f"Advisor stage {state.half}: {operation} complete.")
        return 0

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
            self.say("The Advisor text-only setting is available on systemd hosts.")
            return 1
        state = AdvisorState.read(self.env.root)
        self._text_only(state, on=on)
        state.write(self.env.root)
        return 0

    def status(self) -> int:
        """Prints the state. 0 healthy, 1 set up but not answering, 3 not set up."""
        state = AdvisorState.read(self.env.root)
        if self.env.windows and self.env.windows_service is None:
            return self._windows_disabled()
        if not state.installed:
            self.say(
                "Advisor (Preview): not set up. Run: ragon-admin advisor setup --half {0,1} --peer NAME"
            )
            if self.store.present():
                self.say("model: present (kept from an earlier setup)")
            return 3
        if self.env.windows_service is not None:
            try:
                healthy = self.env.windows_service.healthy()
            except OSError:
                healthy = False
            self.say(f"Advisor (Preview): stage {state.half}, peer {state.peer}, link {state.link}")
            self.say(f"Windows service: {'running' if healthy else 'unavailable'}.")
            if not healthy:
                self.say(WITHOUT_ADVICE)
            return 0 if healthy else 1
        healthy = self.env.engine.healthy()
        try:
            text_only: bool | None = self.env.system.default_target() == TEXT_TARGET
        except (OSError, subprocess.SubprocessError):
            text_only = None  # status must not need systemctl
        self.say(f"Advisor (Preview): half {state.half}, peer {state.peer}, link {state.link}")
        self.say(f"engine: {'answering' if healthy else 'NOT answering'}")
        self.say(
            f"model: {'present' if self.store.present() else 'missing'} ({self.store.size_bytes()} bytes)"
        )
        self.say(
            f"text-only: {'unknown (systemctl did not answer)' if text_only is None else 'yes' if text_only else 'no'}"
        )
        return 0 if healthy else 1

    def remove(self, purge: bool = False) -> int:
        """Unloads the engine, undoes the switch it made, keeps the model unless `purge`."""
        state = AdvisorState.read(self.env.root)
        if self.env.windows:
            manager = self.env.windows_service
            if manager is None:
                return self._windows_disabled()
            if state.installed:
                if self.windows_control("stop"):
                    return 1
                manager.uninstall()
        else:
            self.env.engine.unload()
        if not self.env.windows and state.previous_target:
            self._text_only(state, on=False)
        state.installed = False
        state.half = None
        state.write(self.env.root)
        if purge:
            self.store.purge()
            self.say("✅ Advisor removed; the model was deleted.")
        else:
            self.say("✅ Advisor removed; the model is kept (delete it with --purge).")
        return 0
