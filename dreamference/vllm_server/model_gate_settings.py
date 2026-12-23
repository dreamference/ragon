"""Admin's drain and node settings, saved in the model gate's state folder (tracker #1098).

The gate mounts that folder read-only and reads its files on every request, so a change is seen
without a restart. Two files: `maintenance.json` (the drain Admin's maintenance action sets) and
`node-settings.json` (per node: drain, lowered cap, who it accepts; and the per-user cap `K`).
Releases up to 0.9.11 wrote one folder higher, where nothing read them; `adopt_legacy` takes
those values over once.
"""

from __future__ import annotations

import contextlib
import json
import logging
import os
from collections.abc import Callable, Iterator, Mapping
from pathlib import Path
from typing import Any, Final

from dreamference.config.file_lock import FileLock
from dreamference.vllm_server.model_gate_placement import (
    DEFAULT_CAPACITY,
    MAINTENANCE_FILE,
    PLACEMENT_FILE,
    PRIMARY,
    RULE_KEYS,
    SETTINGS_FILE,
    SETTINGS_VERSION,
    GatePlacement,
)

LOG: Final[logging.Logger] = logging.getLogger(__name__)
GATE_DIR_REL: Final[str] = ".local/state/dreamference/model-gate"
LOCK_FILE: Final[str] = "node-settings.lock"
MOVED_SUFFIX: Final[str] = ".moved"
UNREADABLE_SUFFIX: Final[str] = ".unreadable"
PRIVATE_DIR_MODE: Final[int] = 0o700
PRIVATE_FILE_MODE: Final[int] = 0o600


class GateSettings:
    """The writer's side of the gate's node settings (the gate reads them in `GatePlacement`)."""

    def __init__(self, gate_dir: Path | None = None) -> None:
        """Set up.

        Args:
            gate_dir: The gate's state folder; None means the user's own.
        """
        self.gate_dir = Path.home() / GATE_DIR_REL if gate_dir is None else Path(gate_dir)

    # -- reading ---------------------------------------------------------------------------

    def read(self) -> dict[str, Any]:
        """The settings, empty when nothing was saved.

        Returns:
            `{"version", "user_cap", "nodes"}`.

        Raises:
            ValueError: The file is there but cannot be used; it is left as it is.
        """
        settings = GatePlacement(str(self.gate_dir)).node_settings()
        if settings is None:
            raise ValueError(f"{SETTINGS_FILE} cannot be read; repair or delete it.")
        return settings

    def rules(self) -> dict[str, dict[str, Any]]:
        """Admin's rule per node (`accepts`, `reservedUser`, `reservedGroup`)."""
        return GatePlacement.rules_of(
            {
                nid: entry
                for nid, entry in self.read()["nodes"].items()
                if any(key in entry for key in RULE_KEYS)
            }
        )

    # -- writing ---------------------------------------------------------------------------

    def set_rule(
        self, node_id: str, accepts: bool, reserved_user: str | None, reserved_group: str | None
    ) -> None:
        """Saves who a node accepts. A restriction also needs `start_placement`."""
        rule = {"accepts": accepts, "reservedUser": reserved_user, "reservedGroup": reserved_group}
        self._update(lambda doc: doc["nodes"].setdefault(node_id, {}).update(rule))

    def start_placement(self, node_id: str) -> None:
        """Writes a primary's `placement.json` when there is none.

        The gate applies no rule without that file, so a restriction saved on a box that has
        none would never be read. An existing file, readable or not, is left as it is.

        Args:
            node_id: This node's id.
        """
        with self._locked():
            path = self.gate_dir / PLACEMENT_FILE
            if not path.exists():
                doc = {"node_id": node_id, "role": PRIMARY, "capacity": DEFAULT_CAPACITY}
                self._write(path, {**doc, "peers": []})

    def set_drain(self, node_id: str, drain: bool) -> None:
        """Saves whether a node is drained (R43)."""
        self._update(lambda doc: doc["nodes"].setdefault(node_id, {}).update(drain=drain))

    def set_node_cap(self, node_id: str, cap: int | None) -> None:
        """Saves a node's lowered cap (R55); None takes it away."""
        self._update(lambda doc: doc["nodes"].setdefault(node_id, {}).update(cap=cap))

    def set_user_cap(self, cap: int | None) -> None:
        """Saves the cap `K` on one user's parallel sessions (R55); None means not set."""
        self._update(lambda doc: doc.update(user_cap=cap))

    def replace(
        self,
        rules: Mapping[str, Mapping[str, Any]],
        caps: Mapping[str, int] | None = None,
        user_cap: int | None = None,
    ) -> None:
        """Replaces every rule (a fleet file's restore); drains stay as they are.

        Args:
            rules: Node id to rule.
            caps: Node id to lowered cap; None leaves the saved caps.
            user_cap: The per-user cap; None leaves the saved one.
        """

        def change(doc: dict[str, Any]) -> None:
            nodes = doc["nodes"]
            for entry in nodes.values():
                for key in RULE_KEYS:
                    entry.pop(key, None)
                if caps is not None:
                    entry.pop("cap", None)
            for nid, rule in rules.items():
                nodes.setdefault(nid, {}).update(rule)
            for nid, cap in (caps or {}).items():
                nodes.setdefault(nid, {})["cap"] = cap
            if user_cap is not None:
                doc["user_cap"] = user_cap

        self._update(change)

    def set_maintenance(self, payload: Mapping[str, Any]) -> None:
        """Saves the maintenance drain the gate refuses new sessions for."""
        with self._locked():
            self._write(self.gate_dir / MAINTENANCE_FILE, payload)

    def clear_maintenance(self) -> bool:
        """Ends the maintenance drain.

        Returns:
            Whether there was one.
        """
        with self._locked():
            path = self.gate_dir / MAINTENANCE_FILE
            existed = path.is_file()
            path.unlink(missing_ok=True)
        return existed

    # -- the old folder ----------------------------------------------------------------------

    def adopt_legacy(self) -> None:
        """Takes over, once, what older releases saved beside the gate's folder.

        A file taken over is renamed `<name>.moved`. A file that cannot be read is renamed
        `<name>.unreadable` with a warning and nothing is taken from it: it never had an effect,
        because the gate did not read it. What the gate's folder already holds wins. A failure
        here is logged and never stops the caller.
        """
        old_dir = self.gate_dir.parent
        if not any((old_dir / name).is_file() for name in (MAINTENANCE_FILE, PLACEMENT_FILE)):
            return
        try:
            with self._locked():
                self._adopt_maintenance(old_dir / MAINTENANCE_FILE)
                self._adopt_rules(old_dir / PLACEMENT_FILE)
        except (OSError, ValueError) as err:
            LOG.warning("Old node settings were not taken over: %s", err)

    @staticmethod
    def _old_object(path: Path) -> dict[str, Any] | None:
        """An old file's object; None when there is none or it was set aside as unreadable."""
        if not path.is_file():
            return None
        try:
            data = GatePlacement.read_state(path)
        except (OSError, ValueError, RecursionError):
            data = None
        if not isinstance(data, dict):
            aside = path.with_name(path.name + UNREADABLE_SUFFIX)
            path.replace(aside)
            LOG.warning("%s cannot be read; kept as %s, nothing taken from it.", path, aside.name)
            return None
        return data

    def _adopt_maintenance(self, old: Path) -> None:
        data = self._old_object(old)
        if data is None:
            return
        target = self.gate_dir / MAINTENANCE_FILE
        if not target.exists():
            self._write(target, data)
        old.replace(old.with_name(old.name + MOVED_SUFFIX))

    def _adopt_rules(self, old: Path) -> None:
        data = self._old_object(old)
        if data is None:
            return
        rules = GatePlacement.rules_of(data.get("rules"))
        if rules:
            doc = self.read()
            for nid, rule in rules.items():
                entry = doc["nodes"].setdefault(nid, {})
                if not any(key in entry for key in RULE_KEYS):
                    entry.update(rule)
            self._write(self.gate_dir / SETTINGS_FILE, doc)
        old.replace(old.with_name(old.name + MOVED_SUFFIX))

    # -- files -------------------------------------------------------------------------------

    @contextlib.contextmanager
    def _locked(self) -> Iterator[None]:
        self.gate_dir.mkdir(parents=True, exist_ok=True, mode=PRIVATE_DIR_MODE)
        with (self.gate_dir / LOCK_FILE).open("a+b") as handle:
            FileLock.lock(handle)
            yield

    def _update(self, change: Callable[[dict[str, Any]], object]) -> None:
        with self._locked():
            doc = self.read()
            change(doc)
            if GatePlacement.settings_of(doc) is None or doc["version"] != SETTINGS_VERSION:
                raise ValueError("A cap must be a whole number of at least 1.")
            self._write(self.gate_dir / SETTINGS_FILE, doc)

    @staticmethod
    def _write(path: Path, payload: Mapping[str, Any]) -> None:
        tmp = path.with_name(f".{path.name}.{os.getpid()}.tmp")
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, PRIVATE_FILE_MODE)
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as handle:
                handle.write(json.dumps(dict(payload), indent=2) + "\n")
            tmp.replace(path)
        finally:
            tmp.unlink(missing_ok=True)
