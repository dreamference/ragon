"""Staging for conformance rows 01-45 that the shared staging does not make.

`ask_conformance_staging` finds this module among its parts and asks it for the tags it makes
(`MADE`), for why a row still cannot be staged (`plan`), for the row's state (`stage`), for
whether that state outlives the row (`leaves_state`) and for a model fault (`model_fault`).
Everything it writes is in the seeded, throwaway home, so the node reset undoes it.
"""

from __future__ import annotations

import json
import tomllib
from pathlib import Path
from typing import Any

FORGE_OFF = "forge_off"
FORGE_ON = "forge_on"
# The second node is a pairing record with no address that nothing answers for: the box's read
# of it runs out of time (ask.rs READ_TIMEOUT), which the dashboard shows as node-down.
PROBE_TIMEOUT = "probe_timeout_second"
# The Models control is the product's, not the node's: once the reference carries it, every
# node has it; until then `plan` names the gap.
MODELS = "models_control"
MADE = frozenset({FORGE_OFF, FORGE_ON, PROBE_TIMEOUT, MODELS})

REFERENCE_IDS = Path(__file__).resolve().parent / "data" / "ask_conformance" / "reference_ids.json"
# The Models page's control the row navigates to (bindings.json: models.model-name).
MODELS_CONTROL = "main-model.set."
NO_MEMBER = (
    "backup_failed_second needs the second node to answer its status read with a failed "
    "backup; the staged second node is a pairing record nothing answers for"
)
NO_MODELS_CONTROL = (
    "models_control: this release has no Models page control (main-model.set has no control "
    "in reference_ids.json), so no node state can stage it"
)

FORGE_TABLE = "[forge]"
ENABLED = "enabled"


def _models_control() -> bool:
    """Whether the published reference ids carry the Models page's model control."""
    ids = json.loads(REFERENCE_IDS.read_text(encoding="utf-8"))
    return any(str(control).startswith(MODELS_CONTROL) for control in ids["controls"])


def plan(case: dict[str, Any]) -> str | None:
    """Why this case still cannot be staged, or None when nothing here stands in its way."""
    tags = set(case["setup"])
    if "backup_failed_second" in tags:
        return NO_MEMBER
    if MODELS in tags and not _models_control():
        return NO_MODELS_CONTROL
    return None


def forge_config(home: Path) -> Path:
    """The node's own config in the seeded home (ForgeSettings.config_path, without `~`)."""
    return Path(home) / ".config" / "dreamference" / "config.toml"


def _switch(home: Path, enabled: bool) -> None:
    """Write `[forge] enabled` as ForgeSettings.set_enabled does, keeping the rest of the file."""
    path = forge_config(home)
    lines = path.read_text(encoding="utf-8").splitlines() if path.is_file() else []
    value = f"{ENABLED} = {'true' if enabled else 'false'}"
    out: list[str] = []
    in_forge = written = False
    for line in lines:
        stripped = line.split("#", 1)[0].strip()
        if stripped.startswith("["):
            if in_forge and not written:
                out.append(value)
                written = True
            in_forge = "".join(stripped.split()) == FORGE_TABLE
        elif in_forge and stripped.split("=", 1)[0].strip() == ENABLED:
            if not written:
                out.append(value)
                written = True
            continue
        out.append(line)
    if not written:
        out += [FORGE_TABLE, value] if not in_forge else [value]
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("\n".join(out) + "\n", encoding="utf-8")


def forge_enabled(home: Path) -> bool:
    """The switch as the node reads it: `[forge] enabled`, on when absent (ForgeSettings)."""
    path = forge_config(home)
    if not path.is_file():
        return True
    table = tomllib.loads(path.read_text(encoding="utf-8")).get("forge", {})
    return not (isinstance(table, dict) and table.get(ENABLED) is False)


def stage(home: Path, case: dict[str, Any], values: dict[str, Any]) -> dict[str, str]:
    """Set the forge switch for every row: off where the row wants it off, else on.

    An earlier row may have left it off, so every row checks it; the file is written only when
    the switch has to change.
    """
    del values
    wanted = FORGE_OFF not in case["setup"]
    if forge_enabled(home) != wanted:
        _switch(home, wanted)
    return {}


def leaves_state(case: dict[str, Any]) -> bool:
    """Nothing here outlives the row: every `stage` writes the switch again."""
    del case
    return False


def model_fault(case: dict[str, Any]) -> str | None:
    """No row here wants the model proxy to play a fault."""
    del case
    return None
