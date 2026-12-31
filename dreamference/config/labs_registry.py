"""The Labs registry: experimental switches in the user settings file, all off by default.

Each switch names what it does and how to go back. `list_switches` answers the Labs page, `set_switch`
writes one boolean, and `enabled` is the read side for code that honours a switch.
"""

from pathlib import Path
from typing import Any, Final

from dreamference.config.config_file_storage_manager import ConfigFileStorageManager
from dreamference.config.labs_switch import LabsSwitch

TABLE: Final[str] = "labs"
DIFFUSION_SIDECAR: Final[str] = "diffusion_sidecar"
SHARED_THROTTLE: Final[str] = "shared_throttle"
ASK_RELEASE_FACTS: Final[str] = "ask_release_facts"


SWITCHES: Final[tuple[LabsSwitch, ...]] = (
    LabsSwitch(
        DIFFUSION_SIDECAR,
        "Allows the experimental diffusion sidecar to start alongside the main model "
        "on the next server start.",
        "Switch it off here. If the sidecar is running, the next `ragon-admin server start` "
        "on this node removes it. Reuse the same `--diffusion-port` if you set a custom port.",
    ),
    LabsSwitch(
        SHARED_THROTTLE,
        "Use the same password throttle for every sign-in client on the primary.",
        "Switch it off here and restart the primary accounts service.",
        table="accounts",
    ),
    LabsSwitch(
        ASK_RELEASE_FACTS,
        "Give new Ask threads a short list of product capabilities from the installed release.",
        "Switch it off here. New Ask threads return to the original prompt.",
    ),
)
ENGLISH: Final[dict[str, str]] = {
    "unknownSwitch": "That switch does not exist.",
    "notBool": "A switch is on or off.",
    "on": "Switched on. Take it back by switching it off here.",
    "off": "Switched off.",
}


class LabsRegistry:
    """Lists and changes experimental switches in their respective config tables."""

    @classmethod
    def _table_of(cls, data: dict[str, Any], name: str) -> dict[str, Any]:
        table = data.get(name)
        return table if isinstance(table, dict) else {}

    @classmethod
    def _settings(cls, path: Path) -> dict[str, Any]:
        try:
            return ConfigFileStorageManager.parse_config_file(path)
        except FileNotFoundError:
            return {}

    @classmethod
    def enabled(cls, name: str, path: Path) -> bool:
        """Whether one switch is on; an unknown name or an unset value is off."""
        try:
            switch = next((s for s in SWITCHES if s.name == name), None)
            return (
                switch is not None
                and cls._table_of(cls._settings(path), switch.table).get(name) is True
            )
        except (OSError, ValueError, RecursionError):
            return False

    @classmethod
    def list_switches(cls, path: Path) -> dict[str, Any]:
        """Every switch with its state, effect and rollback instructions."""
        settings = cls._settings(path)
        return {
            "switches": [
                {
                    "name": s.name,
                    "on": cls._table_of(settings, s.table).get(s.name) is True,
                    "effect": s.effect,
                    "rollback": s.rollback,
                }
                for s in SWITCHES
            ]
        }

    @classmethod
    def set_switch(cls, name: str, on: object, path: Path) -> str:
        """Persists one switch and answers the summary; an unknown name or a non-boolean raises before any write."""
        switch = next((s for s in SWITCHES if s.name == name), None)
        if switch is None:
            raise ValueError(ENGLISH["unknownSwitch"])
        if not isinstance(on, bool):
            raise ValueError(ENGLISH["notBool"])
        settings = cls._settings(path)
        existing = settings.get(switch.table, {})
        if not isinstance(existing, dict):
            raise ValueError(f"[{switch.table}] must be a table.")
        ConfigFileStorageManager.save_config_dict(path, {switch.table: {**existing, name: on}})
        return ENGLISH["on" if on else "off"]
