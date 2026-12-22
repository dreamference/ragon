"""The Labs registry: experimental switches kept under `[labs]` in the settings file, all off by default.

Each switch names what it does and how to go back. `list_switches` answers the Labs page, `set_switch`
writes one boolean, and `enabled` is the read side for code that honours a switch.
"""

from pathlib import Path
from typing import Any, Final

from dreamference.config.config_file_storage_manager import ConfigFileStorageManager
from dreamference.config.labs_switch import LabsSwitch

TABLE: Final[str] = "labs"
DIFFUSION_SIDECAR: Final[str] = "diffusion_sidecar"
AUTHENTICATE_PRIMARY_PAGE: Final[str] = "authenticate_primary_page"


SWITCHES: Final[tuple[LabsSwitch, ...]] = (
    LabsSwitch(
        AUTHENTICATE_PRIMARY_PAGE,
        "On a secondary, verify the primary's HTTPS page against the paired primary CA "
        "before sending browsers there. Restart the secondary web service to apply.",
        "Set switch off and restart the secondary web service to return to discovery "
        "by node ID alone.",
    ),
    LabsSwitch(
        DIFFUSION_SIDECAR,
        "Allows the experimental diffusion sidecar to start alongside the main model "
        "on the next server start.",
        "Switch it off here. If the sidecar is running, the next `ragon-admin server start` "
        "on this node removes it. Reuse the same `--diffusion-port` if you set a custom port.",
    ),
)
ENGLISH: Final[dict[str, str]] = {
    "unknownSwitch": "That switch does not exist.",
    "notBool": "A switch is on or off.",
    "on": "Switched on. Take it back by switching it off here.",
    "off": "Switched off.",
}


class LabsRegistry:
    """Reads and writes the `[labs]` table; every switch is off until someone switches it on."""

    @classmethod
    def _table_of(cls, data: dict[str, Any]) -> dict[str, Any]:
        table = data.get(TABLE)
        return table if isinstance(table, dict) else {}

    @classmethod
    def _table(cls, path: Path) -> dict[str, Any]:
        try:
            return cls._table_of(ConfigFileStorageManager.parse_config_file(path))
        except FileNotFoundError:
            return {}

    @classmethod
    def enabled(cls, name: str, path: Path) -> bool:
        """Whether one switch is on; an unknown name or an unset value is off."""
        try:
            return name in {s.name for s in SWITCHES} and cls._table(path).get(name) is True
        except (OSError, ValueError):
            return False

    @classmethod
    def list_switches(cls, path: Path) -> dict[str, Any]:
        """Every switch with its state, effect and rollback instructions."""
        table = cls._table(path)
        return {
            "switches": [
                {
                    "name": s.name,
                    "on": table.get(s.name) is True,
                    "effect": s.effect,
                    "rollback": s.rollback,
                }
                for s in SWITCHES
            ]
        }

    @classmethod
    def set_switch(cls, name: str, on: object, path: Path) -> str:
        """Persists one switch and answers the summary; an unknown name or a non-boolean raises before any write."""
        if name not in {s.name for s in SWITCHES}:
            raise ValueError(ENGLISH["unknownSwitch"])
        if not isinstance(on, bool):
            raise ValueError(ENGLISH["notBool"])
        table = {**cls._table(path), name: on}
        ConfigFileStorageManager.save_config_dict(path, {TABLE: table})
        return ENGLISH["on" if on else "off"]
