"""Staging for conformance rows 01-45 that the shared staging does not make.

`ask_conformance_staging` finds this module among its parts and asks it for the tags it makes
(`MADE`), for why a row still cannot be staged (`plan`), for the row's state (`stage`), for
whether that state outlives the row (`leaves_state`) and for a model fault (`model_fault`).
Everything it writes is in the seeded, throwaway home, so the node reset undoes it.
"""

from __future__ import annotations

import json
import subprocess
import tomllib
from pathlib import Path
from typing import Any

from ask_conformance_staging import SECOND, NotStagedError, write_member_record

from dreamference.admin.backups import AdminBackups
from dreamference.forge.forge_app_ini import WORK_DIR
from dreamference.forge.forge_container import DATA_MOUNT_FORMAT

FORGE_OFF = "forge_off"
FORGE_ON = "forge_on"
# The second node is a pairing record with no address that nothing answers for: the box's read
# of it runs out of time (ask.rs READ_TIMEOUT), which the dashboard shows as node-down.
PROBE_TIMEOUT = "probe_timeout_second"
# The Models control is the product's, not the node's: once the reference carries it, every
# node has it; until then `plan` names the gap.
MODELS = "models_control"
# Row 34 is for an install without the picker: the runner reads the reference of the install
# under test, and leaves the row out where the picker is registered.
MODELS_ABSENT = "models_control_absent"
MODELS_CONTROL = "main-model.set.modelName"
# A real second node, which the rig makes (ask_conformance_node.py --member-admin), answers its
# status read with the failed backup this part records in its home.
BACKUP_FAILED = "backup_failed_second"
# Row 73 (a group removed, then this node wiped) names the second node on the page and needs the
# real one too, with a backup that is fine: the two tags together are only on that row.
REAL_SECOND = frozenset({"group_selected", "second_node_selected"})
MADE = frozenset({FORGE_OFF, FORGE_ON, PROBE_TIMEOUT, MODELS, BACKUP_FAILED})

REFERENCE_IDS = Path(__file__).resolve().parent / "data" / "ask_conformance" / "reference_ids.json"
NO_MEMBER = (
    "backup_failed_second needs a second node that answers its status read: the rig made none "
    "(rebuild the node with ask_conformance_node.py --member-admin)"
)
FAILED_DETAIL = "the backup share did not answer"
NO_MODELS_CONTROL = (
    "models_control: this release has no Models page control (main-model.set has no control "
    "in reference_ids.json), so no node state can stage it"
)

FORGE_TABLE = "[forge]"
# The forge is running when its container is, on this node's own data folder (ForgeContainer.running,
# `docker inspect` of this name), and the node has a role in it (state.json): row 45 ("Forge already
# running") needs both, so the rig starts a stand-in container of that name, with that folder, from
# an image the node's docker already has.
FORGE_CONTAINER = "ragon-forge"
STAND_INS = ("busybox", "alpine")
FORGE_ROLE = "record"
LABEL = "ask-conformance"
NO_DOCKER = "the row wants a running forge, but there is no docker (socket) to run its container"
ENABLED = "enabled"


def _models_control(case: dict[str, Any]) -> bool:
    """Whether the published reference ids carry the very control the row navigates to."""
    ids = json.loads(REFERENCE_IDS.read_text(encoding="utf-8"))
    return case["expect"].get("target") in ids["controls"]


def gaps(case: dict[str, Any]) -> str | None:
    """The product gap a row will fail on, or None: not a staging matter."""
    if MODELS in set(case["setup"]) and not _models_control(case):
        return NO_MODELS_CONTROL
    return None


def plan(case: dict[str, Any]) -> str | None:
    """Why this case still cannot be staged, or None when nothing here stands in its way."""
    # Row 33 needs no node state, only the product's Models control: without it the row is a
    # product gap (`gaps`) and is left out as not staged, not run to fail on the missing control.
    return gaps(case)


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


def forget_backup(home: Path) -> None:
    """The node at `home` has no last backup; its destination and schedule stay."""
    backups = AdminBackups(home)
    state = backups._state()
    if state.pop("last", None) is not None:
        backups._save_state(state)


def member_record(home: Path) -> Path:
    """The second node's pairing record, kept out of the fleet until a row names it."""
    return Path(home) / "askconf-member.json"


def _member(home: Path, wanted: bool, failed: bool = True) -> dict[str, str]:
    """List the real second node on the row that names it (its backup failed or not); else unlist."""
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
    write_member_record(listed, record)
    if failed:
        AdminBackups(member_home(home))._record(False, FAILED_DETAIL)
    else:
        forget_backup(member_home(home))
    return {"$node_second": record["node"], "$name_second": record["name"]}


def _docker(*argv: str) -> subprocess.CompletedProcess:
    """One docker command; exit 127 when there is no docker to run."""
    try:
        return subprocess.run(
            ["docker", *argv], capture_output=True, text=True, timeout=120, check=False
        )
    except (OSError, subprocess.SubprocessError) as error:
        return subprocess.CompletedProcess(argv, 127, "", str(error))


def _forge_data(home: Path) -> Path:
    """The node's forge data folder (ForgeSettings.data_dir)."""
    return Path(home) / ".local" / "share" / "dreamference" / "forge" / "data"


def forge_container_running(home: Path) -> bool:
    """What ForgeContainer.running asks docker: it runs, and on this node's own data folder."""
    found = _docker("inspect", "-f", "{{.State.Running}} " + DATA_MOUNT_FORMAT, FORGE_CONTAINER)
    return found.returncode == 0 and found.stdout.strip() == f"true {_forge_data(home)}"


def _forge_state(home: Path, role: str) -> None:
    """The node's role in the forge (ForgeSettings.state), kept beside what else it holds."""
    path = Path(home) / ".config" / "dreamference" / "forge" / "state.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    state = json.loads(path.read_text(encoding="utf-8")) if path.is_file() else {}
    path.write_text(json.dumps({**state, "role": role}, indent=2, sort_keys=True), encoding="utf-8")


def _image() -> str | None:
    """Pick a shell image for the row-45 status fixture."""
    listing = _docker("images", "--format", "{{.Repository}}")
    if listing.returncode != 0:
        return None
    have = set(listing.stdout.split())
    found = next((name for name in STAND_INS if name in have), None)
    if found is None and _docker("pull", STAND_INS[0]).returncode == 0:
        # The rig's own daemon starts with no image at all (d1): fetch the small one.
        found = STAND_INS[0]
    return found


def _ours() -> bool | None:
    """Whether a container of the forge's name is the rig's own: None when there is none."""
    found = _docker("inspect", "-f", '{{index .Config.Labels "' + LABEL + '"}}', FORGE_CONTAINER)
    return None if found.returncode != 0 else found.stdout.strip() == "1"


def _forge_running(home: Path, wanted: bool) -> None:
    """Make the forge read as running on the row that names it, and as stopped on every other.

    Only the rig's own stand-in is ever removed: a real forge container of that name is left alone
    (and used as it is when it runs). Raises NotStagedError when the row wants a running forge and
    none can be made.
    """
    ours = _ours()
    if not wanted:
        if ours:
            _docker("rm", "-f", FORGE_CONTAINER)
        return
    _forge_state(home, FORGE_ROLE)
    if forge_container_running(home):
        return
    if ours is False:
        raise NotStagedError(
            f"a container named {FORGE_CONTAINER}, stopped or of another account, "
            "is not the rig's: left alone"
        )
    if ours:
        _docker("rm", "-f", FORGE_CONTAINER)
    image = _image()
    if image is None:
        raise NotStagedError(NO_DOCKER)
    data = _forge_data(home)
    # Docker would make a missing folder as root.
    data.mkdir(parents=True, exist_ok=True)
    started = _docker(
        *("run", "-d", "--name", FORGE_CONTAINER, "--label", f"{LABEL}=1"),
        *("-v", f"{data}:{WORK_DIR}", image, "sleep", "86400"),
    )
    if started.returncode != 0 or not forge_container_running(home):
        raise NotStagedError(f"{NO_DOCKER}: {started.stderr.strip()[:120]}")


def stage(home: Path, case: dict[str, Any], values: dict[str, Any]) -> dict[str, str]:
    """Set the forge switch, and list the real second node only on the row that names it.

    An earlier row may have left either in place, so every row checks both; the forge's file is
    written only when the switch has to change.
    """
    del values
    wanted = FORGE_OFF not in case["setup"]
    if forge_enabled(home) != wanted:
        _switch(home, wanted)
    _forge_running(home, FORGE_ON in case["setup"])
    tags = set(case["setup"])
    return _member(home, BACKUP_FAILED in tags or tags >= REAL_SECOND, failed=BACKUP_FAILED in tags)


def leaves_state(case: dict[str, Any]) -> bool:
    """Nothing here outlives the row: every `stage` writes the switch again."""
    del case
    return False


def model_fault(case: dict[str, Any]) -> str | None:
    """No row here wants the model proxy to play a fault."""
    del case
    return None
