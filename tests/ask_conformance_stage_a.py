"""Staging for conformance rows 01-45 that the shared staging does not make.

`ask_conformance_staging` finds this module among its parts and asks it for the tags it makes
(`MADE`), for why a row still cannot be staged (`plan`), for the row's state (`stage`), for
whether that state outlives the row (`leaves_state`) and for a model fault (`model_fault`).
Everything it writes is in the seeded, throwaway home, so the node reset undoes it.
"""

from __future__ import annotations

import json
import time
import tomllib
from pathlib import Path
from typing import Any

from ask_conformance_staging import SECOND, NotStagedError

FORGE_OFF = "forge_off"
FORGE_ON = "forge_on"
# The second node is a pairing record with no address that nothing answers for: the box's read
# of it runs out of time (ask.rs READ_TIMEOUT), which the dashboard shows as node-down.
PROBE_TIMEOUT = "probe_timeout_second"
# The Models control is the product's, not the node's: once the reference carries it, every
# node has it; until then `gaps` names the gap.
MODELS = "models_control"
# Row 34 asks the same question on an install whose reference lacks that control. The reference is
# compiled into the node (ask.rs REFERENCE_JSON), so no state of a node that carries it can stage it.
MODELS_ABSENT = "models_control_absent"
# A real second node, which the rig makes (ask_conformance_node.py --member-admin), answers its
# status read with the failed backup this part records in its home.
BACKUP_FAILED = "backup_failed_second"
MADE = frozenset({FORGE_OFF, FORGE_ON, PROBE_TIMEOUT, MODELS, BACKUP_FAILED})

REFERENCE_IDS = Path(__file__).resolve().parent / "data" / "ask_conformance" / "reference_ids.json"
# The Models page's control the row navigates to (bindings.json: models.model-name).
MODELS_CONTROL = "main-model.set."
NO_MEMBER = (
    "backup_failed_second needs a second node that answers its status read: the rig made none "
    "(rebuild the node with ask_conformance_node.py --member-admin)"
)
BACKUP_STATUS = Path(".local") / "share" / "dreamference" / "admin" / "backup-status.json"
FAILED_DETAIL = "the backup share did not answer"
NO_MODELS_CONTROL = (
    "models_control: this release has no Models page control (main-model.set has no control "
    "in reference_ids.json), so no node state can stage it"
)
NO_REFERENCE = (
    "models_control_absent: the install's reference could not be read, so whether it has the "
    "Models control is not known"
)
MODELS_PRESENT = (
    "models_control_absent: the install under test registers the Models control "
    "(main-model.set.modelName), so only an install built before it can stage the row"
)

FORGE_TABLE = "[forge]"
ENABLED = "enabled"


def _models_control() -> bool:
    """Whether the published reference ids carry the Models page's model control."""
    ids = json.loads(REFERENCE_IDS.read_text(encoding="utf-8"))
    return any(str(control).startswith(MODELS_CONTROL) for control in ids["controls"])


def gaps(case: dict[str, Any]) -> str | None:
    """The product gap a row will fail on, or None: not a staging matter."""
    if MODELS in set(case["setup"]) and not _models_control():
        return NO_MODELS_CONTROL
    return None


def plan(case: dict[str, Any]) -> str | None:
    """Why this case still cannot be staged, or None when nothing here stands in its way."""
    # Row 34 asks for an install without the Models control. Whether the install under test lacks
    # it is the install's to tell (`absent_gap`, from its own reference), not this checkout's.
    del case
    return None


def absent_gap(case: dict[str, Any], registered: bool | None) -> str | None:
    """Why a row that needs the Models control absent cannot run on this install, or None.

    `registered` is whether the install's own reference carries the control; None when the run
    could not read it.
    """
    if MODELS_ABSENT not in set(case["setup"]):
        return None
    if registered is None:
        return NO_REFERENCE
    return MODELS_PRESENT if registered else None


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


def member_home(home: Path) -> Path:
    """The second node's own throwaway home, beside the primary's."""
    home = Path(home)
    return home.with_name(f"{home.name}-member")


def member_record(home: Path) -> Path:
    """The second node's pairing record, kept out of the fleet until a row names it."""
    return Path(home) / "askconf-member.json"


def _member(home: Path, wanted: bool) -> dict[str, str]:
    """List the real second node on the row that names it, with a failed backup; else unlist it."""
    held = member_record(home)
    if not held.is_file():
        if wanted:
            raise NotStagedError(NO_MEMBER)
        return {}
    record = json.loads(held.read_text(encoding="utf-8"))
    nodes = Path(home) / ".config" / "dreamference" / "nodes"
    listed = nodes / f"{record['node']}.json"
    if not wanted:
        listed.unlink(missing_ok=True)
        return {}
    # The real member stands where the stand-in second node would.
    (nodes / f"{SECOND[0]}.json").unlink(missing_ok=True)
    listed.write_text(json.dumps(record), encoding="utf-8")
    status = member_home(home) / BACKUP_STATUS
    status.parent.mkdir(parents=True, exist_ok=True)
    when = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    failed = {"state": "failed", "when": when, "detail": FAILED_DETAIL}
    status.write_text(json.dumps(failed), encoding="utf-8")
    return {"$node_second": record["node"], "$name_second": record["name"]}


def stage(home: Path, case: dict[str, Any], values: dict[str, Any]) -> dict[str, str]:
    """Set the forge switch, and list the real second node only on the row that names it.

    An earlier row may have left either in place, so every row checks both; the forge's file is
    written only when the switch has to change.
    """
    del values
    wanted = FORGE_OFF not in case["setup"]
    if forge_enabled(home) != wanted:
        _switch(home, wanted)
    return _member(home, BACKUP_FAILED in case["setup"])


def leaves_state(case: dict[str, Any]) -> bool:
    """Nothing here outlives the row: every `stage` writes the switch again."""
    del case
    return False


def model_fault(case: dict[str, Any]) -> str | None:
    """No row here wants the model proxy to play a fault."""
    del case
    return None
