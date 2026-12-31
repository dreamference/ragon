"""Admin's drain and node settings, saved in the model gate's state folder (tracker #1098).

The gate mounts that folder read-only and reads its files on every request, so a change is seen
without a restart. Two files: `maintenance.json` (the drain Admin's maintenance action sets) and
`node-settings.json` (per node: drain, lowered cap, who it accepts; and the per-user cap `K`).
Releases up to 0.9.11 wrote one folder higher, where nothing read them. Those values never had
an effect, so an upgrade does not apply them: `set_aside_legacy` renames the files and Admin
says what was set aside.
"""

from __future__ import annotations

import contextlib
import json
import logging
import os
import time
from collections.abc import Callable, Iterator, Mapping
from pathlib import Path
from typing import Any, Final

from dreamference.config.file_lock import FileLock
from dreamference.vllm_server.model_gate_placement import (
    GENERATED_BY,
    GENERATED_KEY,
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
SET_ASIDE_SUFFIX: Final[str] = ".set-aside"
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

    def applied_rules(self) -> dict[str, dict[str, Any]]:
        """The rules the gate applies now: none without a `placement.json`.

        Raises:
            ValueError: Admin's settings cannot be read.
        """
        rules = self.rules()
        path = self.gate_dir / PLACEMENT_FILE
        if not path.exists():
            return {}
        try:
            data = GatePlacement.read_state(path)
        except (OSError, ValueError, RecursionError):
            data = None
        stored = data.get("rules") if isinstance(data, dict) else None
        return {**GatePlacement.rules_of(stored), **rules}

    # -- writing ---------------------------------------------------------------------------

    def set_rule(
        self,
        node_id: str,
        accepts: bool,
        reserved_user: str | None,
        reserved_group: str | None,
        own_id: str | None = None,
    ) -> None:
        """Saves who a node accepts.

        Clearing a restriction Admin set takes Admin's rule away, so what `placement.json` says
        applies again.

        Args:
            node_id: The node the rule is for.
            accepts: Whether it takes sessions.
            reserved_user: The only user it takes, or None.
            reserved_group: The only group it takes, or None.
            own_id: This node's id, for a `placement.json` a restriction needs.
        """
        rule = {"accepts": accepts, "reservedUser": reserved_user, "reservedGroup": reserved_group}

        def change(doc: dict[str, Any]) -> None:
            entry = doc["nodes"].setdefault(node_id, {})
            if self._restricts({node_id: entry}) and not self._restricts({node_id: rule}):
                for key in RULE_KEYS:
                    entry.pop(key, None)
            else:
                entry.update(rule)

        self._update(change, own_id or node_id)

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
        own_id: str = PRIMARY,
        clear_user_cap: bool = False,
    ) -> None:
        """Replaces every rule (a fleet file's restore); drains stay as they are.

        Args:
            rules: Node id to rule.
            caps: Node id to lowered cap; None leaves the saved caps.
            user_cap: The per-user cap; None leaves the saved one.
            clear_user_cap: Removes the saved per-user cap.
            own_id: This node's id, for a `placement.json` a restriction needs.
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
            if user_cap is not None or clear_user_cap:
                doc["user_cap"] = user_cap

        self._update(change, own_id)

    def set_maintenance(self, payload: Mapping[str, Any]) -> None:
        """Saves the maintenance drain the gate refuses new sessions for."""
        with self.locked():
            self._write(self.gate_dir / MAINTENANCE_FILE, payload)

    def clear_maintenance(self) -> bool:
        """Ends the maintenance drain.

        Returns:
            Whether there was one.
        """
        with self.locked():
            path = self.gate_dir / MAINTENANCE_FILE
            existed = path.is_file()
            path.unlink(missing_ok=True)
        return existed

    # -- the old folder ----------------------------------------------------------------------

    def set_aside_legacy(self) -> None:
        """Puts away, once, what older releases saved beside the gate's folder.

        Nothing is taken from those files: the gate never read them, so applying one now would
        change who the box serves. One that says something is renamed `<name>.set-aside` for
        Admin to report (`set_aside_note`); one that says nothing is renamed `<name>.moved`; one
        that cannot be read is renamed `<name>.unreadable` with a warning. A failure here is
        logged and never stops the caller.
        """
        old_dir = self.gate_dir.parent
        if not any((old_dir / name).is_file() for name in (MAINTENANCE_FILE, PLACEMENT_FILE)):
            return
        try:
            with self.locked():
                self._set_aside(old_dir / MAINTENANCE_FILE)
                self._set_aside(old_dir / PLACEMENT_FILE)
        except (OSError, ValueError) as err:
            LOG.warning("Old node settings were not set aside: %s", err)

    def _set_aside(self, old: Path) -> None:
        data = self._old_object(old)
        if data is None:
            return
        said = self._said(old.name, data)
        old.replace(old.with_name(old.name + (SET_ASIDE_SUFFIX if said else MOVED_SUFFIX)))
        if said:
            LOG.warning("%s", said)

    def set_aside_note(self, name: str) -> str | None:
        """What Admin says about an old file that was set aside, or None."""
        path = self.gate_dir.parent / (name + SET_ASIDE_SUFFIX)
        try:
            data = GatePlacement.read_state(path)
        except (OSError, ValueError, RecursionError):
            return None
        return self._said(name, data) if isinstance(data, dict) else None

    def acknowledge_set_aside(self, name: str) -> None:
        """Ends the note about an old file, after Admin has saved something in its place."""
        path = self.gate_dir.parent / (name + SET_ASIDE_SUFFIX)
        with contextlib.suppress(OSError):
            path.replace(path.with_name(name + MOVED_SUFFIX))

    @classmethod
    def _said(cls, name: str, data: Mapping[str, Any]) -> str | None:
        """What an old file asked for; None when it asked for nothing."""
        if name == MAINTENANCE_FILE:
            expires = data.get("expiresAt")
            over = (
                isinstance(expires, int | float)
                and not isinstance(expires, bool)
                and time.time() >= expires
            )
            if data.get("active") is not True or over:
                return None
            return (
                f"Set aside, not applied: a maintenance drain saved by an older release "
                f"({str(data.get('message') or 'no message')!r}), which the model gate never "
                "read. Turn maintenance on again if it is still wanted."
            )
        asked = []
        for nid, rule in GatePlacement.rules_of(data.get("rules")).items():
            if rule["reservedUser"]:
                asked.append(f"{nid} reserved for user {rule['reservedUser']}")
            if rule["reservedGroup"]:
                asked.append(f"{nid} reserved for group {rule['reservedGroup']}")
            if not rule["accepts"]:
                asked.append(f"{nid} closed")
        if not asked:
            return None
        return (
            f"Set aside, not applied: node rules saved by an older release ({'; '.join(asked)}), "
            "which the model gate never read. Set them again if they are still wanted."
        )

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

    # -- files -------------------------------------------------------------------------------

    @contextlib.contextmanager
    def locked(self) -> Iterator[None]:
        """Keeps every other change of these files waiting while the block runs."""
        self.gate_dir.mkdir(parents=True, exist_ok=True, mode=PRIVATE_DIR_MODE)
        with FileLock.holding(self.gate_dir / LOCK_FILE):
            yield

    @staticmethod
    def _restricts(nodes: Mapping[str, Any]) -> bool:
        """Whether any of these rules keeps somebody out."""
        return any(
            not rule["accepts"] or rule["reservedUser"] or rule["reservedGroup"]
            for rule in GatePlacement.rules_of(dict(nodes)).values()
        )

    @staticmethod
    def _generated(node_id: object) -> dict[str, Any]:
        """The `placement.json` of a box that had none and got a restriction (no capacity)."""
        doc = {"node_id": node_id, "role": PRIMARY, "peers": []}
        return {**doc, GENERATED_KEY: GENERATED_BY}

    def _drop_generated_placement(self) -> None:
        """Removes a `placement.json` this class wrote and nobody has changed since."""
        path = self.gate_dir / PLACEMENT_FILE
        try:
            data = GatePlacement.read_state(path)
        except (OSError, ValueError, RecursionError):
            return
        if isinstance(data, dict) and data == self._generated(data.get("node_id")):
            path.unlink(missing_ok=True)

    def _update(
        self, change: Callable[[dict[str, Any]], object], own_id: str | None = None
    ) -> None:
        """Changes the settings; `own_id` says rules changed, so `placement.json` follows.

        The gate applies no rule without that file: a box with none gets one with its first
        restriction and loses it with its last. That file sets no session limit. An existing
        file is otherwise left as it is.
        """
        with self.locked():
            doc = self.read()
            change(doc)
            if GatePlacement.settings_of(doc) is None or doc["version"] != SETTINGS_VERSION:
                raise ValueError("A cap must be a whole number of at least 1.")
            path = self.gate_dir / PLACEMENT_FILE
            restricted = own_id is not None and self._restricts(doc["nodes"])
            if own_id is not None and not restricted:
                self._drop_generated_placement()
            self._write(self.gate_dir / SETTINGS_FILE, doc)
            if restricted and not path.exists():
                self._write(path, self._generated(own_id))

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
