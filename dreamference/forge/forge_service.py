"""The forge on this node: setup, the user units, on and off, and the ten-minute tick.

Setup runs at `node enable` (specs/DREAMFERENCE_RAGON_FORGEJO.md §2, §5.2, §7).

Units, all user units (the node's user lingers):

- `ragon-forge.service` runs the container in the foreground (`ragon-admin forge run`), so
  the bind addresses are resolved at every start;
- `ragon-forge-tick.timer`, every ten minutes: the storage budget, the hooks, the GitHub
  mirror's sweep on the primary;
- `ragon-forge-backup.timer`, 06:30 local: the nightly backup (the record only);
- `ragon-forge-check.timer`, monthly: `restore --check` of the newest set this node holds;
- `ragon-forge-mirror.path`: runs the GitHub mirror seconds after a push (the record only).

Only the primary runs the forge. Paired nodes and legacy mirrors keep their existing stores.
"""

import json
import os
import socket
import subprocess
import sys
import uuid
from pathlib import Path
from typing import Any, Final

from dreamference.config.ports import WEB_PORT
from dreamference.config.unit_log_directives import UnitLogDirectives
from dreamference.forge.forge_accounts import ForgeAccounts
from dreamference.forge.forge_anonymity import ForgeAnonymity
from dreamference.forge.forge_app_ini import ForgeAppIni
from dreamference.forge.forge_bind import ForgeBind
from dreamference.forge.forge_container import ForgeContainer
from dreamference.forge.forge_settings import (
    HTTP_PORT,
    MEMORY_CAP_GIB,
    ROLE_MIRROR,
    ROLE_RECORD,
    ROLES,
    SERVICE_TYPE,
    SETTLED_RECORD,
    UNIT,
    WEB_PATH,
    ForgeSettings,
)
from dreamference.forge.forge_state_error import ForgeStateError

TIMERS: Final[tuple] = (
    "ragon-forge-tick.timer",
    "ragon-forge-backup.timer",
    "ragon-forge-check.timer",
    "ragon-forge-mirror.path",
)
# How long a paired node may take to say whether it holds the record.
ASK_TIMEOUT_S: Final[float] = 30.0
GIB_IN_GB: Final[float] = 1024**3 / 1000**3
# What `--record` takes besides a node id: a person's word that this node holds the record, and a
# provisioning node's word that it knows of none.
RECORD_HERE: Final[str] = "here"
RECORD_UNKNOWN: Final[str] = "unknown"
WAITS: Final[str] = (
    "nobody told this machine that it holds the forge, which runs on one node only: if this is the "
    "one, run `ragon-admin forge on --record here`"
)
ROLE_CHANGED: Final[str] = (
    "this node's role in the forge changed while its forge was set up, so nothing was announced; "
    "run `ragon-admin forge on` again"
)
# How the last `setup` ended (`ForgeService.last_outcome`). A refusal leaves role and data alone.
RUNS: Final[str] = "runs"
OFF: Final[str] = "off"
WAITING: Final[str] = "waiting"
REFUSED: Final[str] = "refused"
FAILED: Final[str] = "failed"
# `ensure_oauth`: trust the issuer, load the source, then confirm nothing is left to change.
OAUTH_ROUNDS: Final[int] = 3
# An IPv6 address has it and an IPv4 one has not.
IPV6_SEPARATOR: Final[str] = ":"


# What `systemctl --user` says (lower case) when no user session answers.
BUS_ERROR: Final[str] = "bus"
PRIMARY_ONLY: Final[str] = "The forge runs only on the primary node. Any local forge data is kept."
# The state's key for the primary this node was paired with when its operator restored the forge.
RESTORED_UNDER: Final[str] = "restored_under"
# The secret file that says the operator was told about a stopped copy.
COPY_STOPPED_TOLD: Final[str] = "copy-stopped-told"
COPY_STOPPED: Final[str] = (
    "The forge runs only on the first node now, so the copy on this node was stopped and stays off. "
    "Nothing was deleted; its data is still in {folder}. If the first node is lost, "
    "`ragon-admin forge promote` on the node that holds the nightly backup restores it."
)
MOVED_STOPPED: Final[str] = (
    "The forge runs only on the primary node now, so the one on this node was stopped and stays "
    "off. Nothing was deleted; its data is still in {folder}."
)


class ForgeService:
    """Sets the forge up and keeps it running."""

    # Why the last `setup` returned False, a fixed sentence (never command output, which can hold secrets).
    last_failure: str = ""
    # How it ended: RUNS, OFF, WAITING, REFUSED or FAILED; "" before the first one.
    last_outcome: str = ""

    @classmethod
    def unit_dir(cls) -> Path:
        """Return the folder of the user's systemd units.

        Returns:
            Path: `~/.config/systemd/user`.
        """
        return Path("~/.config/systemd/user").expanduser()

    @classmethod
    def admin_executable(cls) -> str:
        """Return the path of this node's `ragon-admin`.

        Returns:
            str: This node's `ragon-admin`, by path (units run with a minimal PATH).
        """
        from dreamference.node.node_serve import NodeServe

        return NodeServe.admin_executable()

    @classmethod
    def units(cls) -> dict[str, str]:
        """Render the forge's unit files.

        Returns:
            dict[str, str]: Each unit file's name and text.
        """
        admin = cls.admin_executable()
        trigger = ForgeSettings.data_dir() / "ragon" / "pushed"

        def oneshot(description: str, command: str) -> str:
            return (
                f"[Unit]\nDescription={description}\n\n[Service]\n"
                + UnitLogDirectives.block("forge")
                + f"Type=oneshot\nExecStart={admin} forge {command}\nNice=10\n"
            )

        return {
            UNIT: (
                "[Unit]\nDescription=Ragon forge (Forgejo)\nAfter=network-online.target\n\n"
                "[Service]\n" + UnitLogDirectives.block("forge") + f"ExecStart={admin} forge run\n"
                f"ExecStop={admin} forge run --stop\nRestart=on-failure\nRestartSec=30\n\n"
                "[Install]\nWantedBy=default.target\n"
            ),
            "ragon-forge-tick.service": oneshot("Ragon forge: budget, hooks, mirrors", "tick"),
            "ragon-forge-tick.timer": (
                "[Unit]\nDescription=Ragon forge tick\n\n[Timer]\nOnBootSec=5min\n"
                "OnUnitActiveSec=10min\n\n[Install]\nWantedBy=timers.target\n"
            ),
            "ragon-forge-backup.service": oneshot(
                "Ragon forge: nightly backup", "backup --scheduled"
            ),
            "ragon-forge-backup.timer": (
                "[Unit]\nDescription=Ragon forge nightly backup\n\n[Timer]\n"
                "OnCalendar=*-*-* 06:30:00\nPersistent=true\n\n"
                "[Install]\nWantedBy=timers.target\n"
            ),
            "ragon-forge-check.service": oneshot("Ragon forge: restore check", "restore --check"),
            "ragon-forge-check.timer": (
                "[Unit]\nDescription=Ragon forge monthly restore check\n\n[Timer]\n"
                "OnCalendar=monthly\nPersistent=true\n\n[Install]\nWantedBy=timers.target\n"
            ),
            "ragon-forge-mirror.service": oneshot(
                "Ragon forge: GitHub mirror", "github-mirror --run"
            ),
            "ragon-forge-mirror.path": (
                f"[Unit]\nDescription=Ragon forge: a push arrived\n\n[Path]\n"
                f"PathModified={trigger}\n\n[Install]\nWantedBy=default.target\n"
            ),
        }

    @classmethod
    def user_bus_environment(cls) -> dict[str, str]:
        """The environment in which `systemctl --user` finds this user's service manager.

        A process started outside a login session (the web service answering an Ask review, a
        forced command) has no `XDG_RUNTIME_DIR`; the directory is the same for every session.
        """
        environment = dict(os.environ)
        runtime = f"/run/user/{os.getuid()}" if hasattr(os, "getuid") else ""
        if runtime and not environment.get("XDG_RUNTIME_DIR") and Path(runtime).is_dir():
            environment["XDG_RUNTIME_DIR"] = runtime
        return environment

    @classmethod
    def systemctl(cls, *arguments: str) -> subprocess.CompletedProcess:
        """Run `systemctl --user`.

        Args:
            *arguments: `systemctl --user`'s arguments.

        Returns:
            subprocess.CompletedProcess: Its result.
        """
        try:
            return subprocess.run(
                ["systemctl", "--user", *arguments],
                capture_output=True,
                text=True,
                timeout=120,
                check=False,
                env=cls.user_bus_environment(),
            )
        except (OSError, subprocess.SubprocessError) as error:
            return subprocess.CompletedProcess(arguments, 1, "", str(error))

    @classmethod
    def install_units(cls) -> None:
        """Write the unit files and reload systemd."""
        folder = cls.unit_dir()
        folder.mkdir(parents=True, exist_ok=True)
        (ForgeSettings.make_private_dirs() / "ragon").mkdir(parents=True, exist_ok=True)
        for name, text in cls.units().items():
            (folder / name).write_text(text)
        cls.systemctl("daemon-reload")

    @classmethod
    def _refresh_legacy_unit(cls) -> None:
        """Replace an installed name-only Docker unit before using it again."""
        path = cls.unit_dir() / UNIT
        try:
            previous = path.read_text()
        except FileNotFoundError:
            return
        legacy_start = f" rm -f {ForgeContainer.name}\n"
        legacy_stop = f" stop -t 30 {ForgeContainer.name}\n"
        if legacy_start in previous or legacy_stop in previous:
            path.write_text(cls.units()[UNIT])
            if cls.systemctl("daemon-reload").returncode != 0:
                path.write_text(previous)
                raise OSError("systemd did not reload the forge unit")

    @classmethod
    def host_name(cls) -> str:
        """Return this machine's name without a domain.

        Returns:
            str: This machine's name without a domain.
        """
        return socket.gethostname().split(".")[0]

    @classmethod
    def asked_record(cls) -> tuple[bool, dict[str, str] | None]:
        """Look for another node's forge of record and ask it, over the pairing, whether it is one.

        What a node announces is a hint about whom to ask. Only a paired node can answer, and it
        answers with its own id; two that say yes settle nothing.

        Returns:
            tuple[bool, dict[str, str] | None]: Whether any node announces a record, and the
            `node` and `name` of the one that answered for it, or None.
        """
        from dreamference.node.node_browser import NodeBrowser
        from dreamference.node.node_identity import NodeIdentity
        from dreamference.node.node_pairing import NodePairing

        mine = NodeIdentity.read()
        announced = {
            str(entry.get("node") or "")
            for entry in NodeBrowser.browse_service(SERVICE_TYPE)
            if entry.get("role") == ROLE_RECORD and entry.get("node") != mine
        }
        answered = []
        for record in NodePairing.paired() if announced else []:
            name = cls._record_name(record) if record["node"] in announced else None
            if name is not None:
                answered.append({"node": record["node"], "name": name})
        return bool(announced), answered[0] if len(answered) == 1 else None

    @classmethod
    def _record_name(cls, record: dict[str, Any]) -> str | None:
        """Ask a paired node whether it holds the record.

        Args:
            record: Its pairing.

        Returns:
            str | None: The host name it gives itself, or None unless it answers with its own id.
        """
        from dreamference.node.node_pairing import NodePairing

        answer = NodePairing.run(record, "forge-mirror-plan", timeout=ASK_TIMEOUT_S)
        try:
            plan = json.loads(answer.stdout) if answer.returncode == 0 else None
        except ValueError:
            return None
        if not isinstance(plan, dict) or plan.get("record_node") != record["node"]:
            return None
        return str(plan.get("record_name") or "")

    @staticmethod
    def unsettled_record(state: dict[str, Any]) -> str:
        """Return the inherited record ID if this mirror still needs confirmation.

        Args:
            state: The role snapshot being considered.

        Returns:
            str: The record ID, or an empty string when no confirmation is needed.
        """
        node = str(state.get("record_node") or "")
        if state.get("role") == ROLE_MIRROR and state.get(SETTLED_RECORD) != node:
            return node
        return ""

    @classmethod
    def _confirmed_state(cls) -> dict[str, Any] | None:
        """Read the role snapshot that can be used to provision another node.

        Returns:
            dict[str, Any] | None: The snapshot, or None if its record could not be confirmed.
        """
        from dreamference.node.node_pairing import NodePairing

        state = ForgeSettings.decided_state()
        node = cls.unsettled_record(state)
        if not node:
            return state
        # The paired node can take time to answer. Recheck the decision under the lock afterwards.
        paired = NodePairing.find(node)
        if paired is None or cls._record_name(paired) is None:
            return None
        with ForgeSettings.state_lock():
            now = ForgeSettings.kept_state()
            if now.get("role") != ROLE_MIRROR or now.get("record_node") != node:
                return None
            ForgeSettings.update_state(**{SETTLED_RECORD: node})
            return now

    @classmethod
    def record_arguments(cls) -> list[str]:
        """Say which machine holds the record, for a machine this one provisions.

        Returns:
            list[str]: `--record NODE [--record-name NAME]` for that machine's `forge on`; NODE is
            `unknown` when this node has no role itself and no paired node answers for the record, or
            when its local role cannot be read or its mirror record cannot be confirmed.
        """
        from dreamference.node.node_identity import NodeIdentity

        try:
            state = cls._confirmed_state()
        except OSError:
            state = None
        if state is None:
            return ["--record", RECORD_UNKNOWN]
        role = state.get("role")
        node = name = None
        if role == ROLE_RECORD:
            node, name = NodeIdentity.read(), cls.host_name()
        elif role == ROLE_MIRROR:
            node, name = state.get("record_node"), state.get("record_name")
        elif found := cls.asked_record()[1]:
            node, name = found["node"], found["name"]
        arguments = ["--record", node or RECORD_UNKNOWN]
        if node and name:
            arguments += ["--record-name", name]
        return arguments

    @classmethod
    def holds_no_repository(cls) -> bool:
        """Tell whether this node's forge has no repository on disk, running or not.

        Returns:
            bool: False also when the repositories folder or the state cannot be read or changes
            during the look, or the role came here by a `forge move`, or a move has frozen the forge.
        """
        from dreamference.forge.forge_move import ForgeMove

        try:
            if (
                ForgeSettings.kept_state().get("previous_record")
                or ForgeMove.frozen_flag().exists()
            ):
                return False
        except OSError:
            return False
        return ForgeSettings.no_repository_on_disk()

    @staticmethod
    def _names_a_record(node: str) -> bool:
        """Tell whether `--record` takes this word."""
        if node in (RECORD_HERE, RECORD_UNKNOWN):
            return True
        try:
            uuid.UUID(node)
        except ValueError:
            return False
        return True

    @classmethod
    def record_refusal(cls, node: str) -> str:
        """Say why `forge on --record NODE` cannot be taken here.

        Args:
            node: A node id, `here`, or `unknown`.

        Returns:
            str: The reason, or "" when it can.
        """
        from dreamference.node.node_identity import NodeIdentity

        if not cls._names_a_record(node):
            return f"--record takes a node id, `{RECORD_HERE}` or `{RECORD_UNKNOWN}`, not {node!r}"
        here = node in (RECORD_HERE, NodeIdentity.read())
        if not here and node != RECORD_UNKNOWN:
            # Another node runs the forge, and nothing here keeps a live copy of it.
            return PRIMARY_ONLY
        try:
            # The word that this node holds the record is what a node that lost its role needs.
            state = ForgeSettings.kept_state() if here else ForgeSettings.decided_state()
        except ForgeStateError as error:
            return str(error)
        if state.get("role") == ROLE_MIRROR and node == RECORD_HERE:
            return "this node is a mirror; `ragon-admin forge on` makes its copy the forge"
        return ""

    @classmethod
    def note_record(cls, node: str, name: str = "") -> str:
        """Keep what another node (or a person) said about who holds the record.

        A node without a role keeps it until the setup decides; one with a role stays as it is.
        Another node's record is refused: the forge runs on one node and has no mirrors.

        Args:
            node: A node id, `here` or `unknown`.
            name: The record's host name, when known.

        Returns:
            str: Why it was refused, with nothing changed, or "".
        """
        from dreamference.node.node_identity import NodeIdentity

        with ForgeSettings.state_lock():
            refusal = cls.record_refusal(node)
            if refusal:
                return refusal
            mine = NodeIdentity.read() or ""
            if node == RECORD_HERE:
                node = mine
            state = ForgeSettings.kept_state()
            if not state.get("role") and not (node == RECORD_UNKNOWN and state.get("told_record")):
                ForgeSettings.update_state(told_record={"node": node, "name": name})
        return ""

    @classmethod
    def not_stopped(cls) -> str:
        """Stop the forge's unit and look whether its container is really gone.

        Whoever moves the data or gives the role away holds the state lock and calls it first.

        Returns:
            str: Why it is not known to be stopped, or "".
        """
        from dreamference.forge.forge_move import UNIT_NOT_LOADED

        stopped = cls.systemctl("stop", UNIT)
        if stopped.returncode not in (0, UNIT_NOT_LOADED):
            return f"the forge here did not stop ({(stopped.stderr or '').strip()[-200:]})"
        if not ForgeContainer.stopped():
            return "docker does not confirm that the forge's container here stopped"
        return ""

    @classmethod
    def decide_role(cls) -> str | None:
        """Decide the role once and keep it: a node that is not paired is the record.

        What the network announces does not count: another node's forge there is another fleet's,
        or a copy that is about to stop. A node that was told that nobody knows, or that another
        node holds the record, has no role until it is told that it holds the record itself.

        Returns:
            str | None: `record`, the role kept from before, or None while this node waits.

        Raises:
            ForgeStateError: The state file is there but cannot be read, or it keeps no role
                although repositories are on disk.
        """
        from dreamference.node.node_identity import NodeIdentity

        with ForgeSettings.state_lock():
            state = ForgeSettings.kept_state()
            if state.get("role"):
                return str(state["role"])
            told = state.get("told_record")
            if not (isinstance(told, dict) and told.get("node") == NodeIdentity.read()):
                ForgeSettings.decided_state()
                if told is not None:
                    return None
            ForgeSettings.update_state(role=ROLE_RECORD, told_record=None)
            return ROLE_RECORD

    @classmethod
    def record_address(cls) -> str | None:
        """Resolve the forge of record's address now, by its node id.

        Returns:
            str | None: The forge of record's address now, resolved by its node id, or None.
        """
        from dreamference.node.node_browser import NodeBrowser

        wanted = ForgeSettings.state().get("record_node")
        if not wanted:
            return None
        found = {
            entry["address"].split("%")[0]
            for entry in NodeBrowser.browse_service(SERVICE_TYPE) + NodeBrowser.browse()
            if entry.get("node") == wanted and entry.get("address")
        }
        # The same pick whatever order avahi lists them in (IPv4 first): the tick restarts a
        # mirror whose record address differs from the one it started with.
        return min(found, key=lambda address: (IPV6_SEPARATOR in address, address), default=None)

    @classmethod
    def primary_refusal(cls) -> str | None:
        """Refuse a paired secondary or a legacy mirror without electing a replacement.

        A paired node whose operator restored the forge on it is the exception, as long as it stays
        paired with the same primary: it is the forge's only node.
        """
        from dreamference.node.node_primary_only import NodePrimaryOnly

        role = ForgeSettings.role()
        if NodePrimaryOnly.on():
            restored = ForgeSettings.state().get(RESTORED_UNDER)
            if (
                role == ROLE_RECORD
                and restored is not None
                and NodePrimaryOnly.primary() in ("", restored)
            ):
                return None
            return PRIMARY_ONLY
        return PRIMARY_ONLY if role == ROLE_MIRROR else None

    @classmethod
    def _start_refusal(cls) -> str | None:
        """Refuse an explicit start on a paired node, or while an old copy's first node answers.

        Returns:
            str | None: Why the forge does not start here, or None.
        """
        from dreamference.forge.forge_first_node import ForgeFirstNode
        from dreamference.node.node_primary_only import NodePrimaryOnly

        if ForgeSettings.role() != ROLE_MIRROR or NodePrimaryOnly.on():
            refusal = cls.primary_refusal()
            commands = ForgeFirstNode.hand_over() if refusal else ""
            return f"{refusal}\n{commands}" if commands else refusal
        state = ForgeSettings.state()
        record = state.get("record_node")
        _, answering = ForgeFirstNode.look([record] if record else [])
        if not answering:
            return None
        name = state.get("record_name") or answering
        if commands := ForgeFirstNode.hand_over():
            return f"{name}, the forge's node until now, still answers.\n{commands}"
        return (
            f"The forge's first node, {name}, still answers. "
            "The forge runs on one node only: turn it off there first."
        )

    @classmethod
    def _retire_secondary(cls, tell: bool = True) -> bool:
        """Disable old units and withdraw the service while keeping every store in place.

        Args:
            tell: Say once that the copy stopped; the timer's output reaches nobody.

        Returns:
            bool: Whether nothing of an old copy runs any more.
        """
        from dreamference.forge.forge_first_node import ForgeFirstNode

        if ForgeSettings.role() in ROLES or (cls.unit_dir() / UNIT).exists():
            try:
                cls.stop_units()
            except OSError as error:
                cls.last_failure = str(error)
                print(f"❌ {error}")
                return False
            if tell and not ForgeSettings.read_secret(COPY_STOPPED_TOLD):
                commands = ForgeFirstNode.hand_over()
                stopped = MOVED_STOPPED if commands else COPY_STOPPED
                print(f"💡 {stopped.format(folder=ForgeSettings.share_dir())}")
                if commands:
                    print(commands)
                ForgeSettings.write_secret(COPY_STOPPED_TOLD, "1")
        return True

    @classmethod
    def run_arguments(cls) -> list[str]:
        """Write the forge's files and build the container's `docker run` command, resolved now.

        Returns:
            list[str]: The container's `docker run` command, resolved now.
        """
        data = ForgeSettings.make_private_dirs()
        role = ForgeSettings.role() or ROLE_RECORD
        ForgeAppIni.write(data, cls.host_name(), role)
        ForgeAnonymity.write_patterns(data)
        record_address = cls.record_address() if role == ROLE_MIRROR else None
        if role == ROLE_MIRROR:
            ForgeSettings.update_state(record_address_at_start=record_address or "")
        addresses = ForgeBind.advertised_addresses()
        ForgeSettings.update_state(addresses_at_start=sorted(addresses))
        from dreamference.forge.forge_oauth_client import STATE_GATEWAY, ForgeOauthClient

        hosts, mounts, environment = ForgeOauthClient.container_arguments()
        gateway = ForgeOauthClient.closed_port_gateway()
        ForgeSettings.update_state(**{STATE_GATEWAY: gateway})
        from dreamference.vllm_server.model_gate import ModelGate

        try:
            ModelGate.write_forge(gateway)
        except OSError as error:
            print(f"⚠️  The model gate was not told of the forge; its Ragon sign-in fails: {error}")
        return ForgeContainer.run_arguments(
            data, addresses, record_address, mounts, hosts, environment
        )

    @classmethod
    def run(cls) -> int:
        """Replace this process with the container (the unit's `ExecStart`).

        Returns:
            int: Only when docker could not be started.
        """
        from dreamference.forge.forge_backup import ForgeBackup

        try:
            ForgeBackup.settle_swap()
            if refusal := cls.primary_refusal():
                print(f"💡 {refusal}")
                return 0
            state = ForgeSettings.decided_state()
            if not state.get("role") and state.get("told_record"):
                raise ForgeStateError(f"This node's forge waits: {WAITS}.")
            if state.get("role") != ROLE_RECORD or not ForgeSettings.enabled():
                return 0
            ForgeContainer.prepare_start()
        except OSError as error:
            print(f"❌ {error}", file=sys.stderr)
            return 1
        if not ForgeContainer.ensure_network() or not ForgeContainer.ensure_image():
            print("❌ Docker could not prepare the forge's network or image.", file=sys.stderr)
            return 1
        argv = cls.run_arguments()
        sys.stdout.flush()
        os.execvp(argv[0], argv)
        return 1  # pragma: no cover - execvp does not return

    @classmethod
    def restart(cls) -> bool:
        """Restart the forge's unit, never while its role changes.

        Returns:
            bool: Whether the unit restarted.
        """
        with ForgeSettings.state_lock():
            try:
                cls._refresh_legacy_unit()
            except OSError:
                return False
            return cls.systemctl("restart", UNIT).returncode == 0

    @classmethod
    def rebind(cls) -> bool:
        """Restart the forge when what its container was started with no longer holds.

        `node disable` runs it, so do a pairing and its end (`NodePrimaryOnly.apply`), closing the
        model port, and the tick: the forge then follows the node off the LAN, back onto it, and
        through a DHCP change, and asks the Ragon sign-in where the gate listens. A failed `ip`
        reads as no LAN, so the forge falls back to loopback and returns at the next tick.

        Returns:
            bool: Whether the forge was restarted.
        """
        if cls.primary_refusal():
            if not cls._retire_secondary():
                raise OSError(cls.last_failure)
            return False
        if ForgeSettings.role() != ROLE_RECORD or not ForgeContainer.running():
            return False
        from dreamference.forge.forge_oauth_client import STATE_GATEWAY, ForgeOauthClient

        published = ForgeSettings.state().get("addresses_at_start")
        addresses = sorted(ForgeBind.advertised_addresses())
        asked = ForgeSettings.state().get(STATE_GATEWAY) or ""
        moved = ForgeOauthClient.closed_port_gateway() != asked
        if not moved and (addresses == published or (published is None and addresses)):
            # A forge started before its addresses were kept has nothing to compare: it is left
            # alone unless it must leave the LAN.
            return False
        print(
            "💡 The model port was closed or opened; restarting the forge's container, so its "
            "Ragon sign-in reaches the gate."
            if moved
            else "💡 The node's advertised addresses changed; the forge listens on "
            f"{', '.join(addresses) or 'loopback only'} now; restarting its container."
        )
        restarted = cls.restart()
        if not restarted:
            print(f"⚠️  The forge did not start again: `journalctl --user -u {UNIT}` says why.")
        return restarted

    @classmethod
    def advertise(cls, role: str | None) -> None:
        """Add the forge's record to the node's advertisement, or remove it.

        Args:
            role: `record`, `mirror`, or None to stop advertising the forge.
        """
        from dreamference.node.node_service_file import NodeServiceFile

        NodeServiceFile.update(forge=(role, HTTP_PORT) if role else None)

    @classmethod
    def _start_as(cls, role: str) -> subprocess.CompletedProcess | None:
        """Start the forge's units, never between another process's stop and its new role.

        Args:
            role: The role this set-up settled.

        Returns:
            subprocess.CompletedProcess | None: The restart's result; None when the role changed.
        """
        with ForgeSettings.state_lock():
            if ForgeSettings.role() != role:
                return None
            cls.systemctl("enable", UNIT, *TIMERS)
            return cls.systemctl("restart", UNIT)

    @classmethod
    def publish(cls, role: str) -> str:
        """Announce the forge, once a last look shows it running in the role it was set up for.

        Args:
            role: The role this set-up settled.

        Returns:
            str: Why nothing was announced, or "".
        """
        with ForgeSettings.state_lock():
            if ForgeSettings.role() != role:
                return ROLE_CHANGED
            if not ForgeSettings.enabled():
                cls.systemctl("disable", "--now", UNIT, *TIMERS)
                return "the forge was switched off while it was set up"
            if not ForgeContainer.running():
                return f"the forge's container does not run; `journalctl --user -u {UNIT}` says why"
            cls.advertise(role)
        return ""

    @classmethod
    def setup(cls, show_password: bool = True, record: tuple[str, str] | None = None) -> bool:
        """Set the forge up and start it (what `node enable` runs, and `forge on`).

        Args:
            show_password: Show the owner's password when it is generated now.
            record: Node id and host name of the record, as `note_record` takes them.

        Returns:
            bool: Whether the forge runs.
        """
        cls.last_failure, cls.last_outcome = "", FAILED
        # Kept before anything can return: a forge set up later must still know it.
        refusal = cls.note_record(*record) if record and not cls.primary_refusal() else ""
        if refusal:
            print(f"❌ {refusal}")
            cls.last_failure, cls.last_outcome = refusal, REFUSED
            return False
        return cls._set_up(show_password)

    @classmethod
    def _set_up(cls, show_password: bool) -> bool:
        """Settle the role and start the forge; `setup` has kept what it was told."""
        outcome = cls._setup_preflight()
        if outcome is not None:
            return outcome
        if cls._prepared_role() is None or not cls._started(ROLE_RECORD):
            return False
        ready, password = ForgeAccounts.ensure()
        if not ready:
            cls.last_failure = "the forge's accounts could not be set up"
            return False
        if ForgeAccounts.owner_is_admin():
            print("⚠️  The forge's owner account is an administrator; it should not be.")
        cls.ensure_oauth()
        cls.systemctl("start", *TIMERS)
        unpublished = cls.publish(ROLE_RECORD)
        if unpublished:
            return cls._not_published(unpublished)
        cls.last_outcome = RUNS
        addresses = ForgeBind.advertised_addresses()
        where = (
            ", ".join(f"http://{address}:{HTTP_PORT}/" for address in addresses) or "loopback only"
        )
        from dreamference.forge.forge_backup import ForgeBackup
        from dreamference.forge.forge_repositories import ForgeRepositories

        ForgeRepositories.install_hooks(mirror_trigger=True)
        cls.ensure_phone()
        print(
            f"✅ The forge of record runs: in a browser at https://{cls.host_name()}.local:{WEB_PORT}{WEB_PATH} "
            f"through `ragon web`, signed in on paired devices; git and the API on {where}."
        )
        _, warning = ForgeBackup.destination_warning()
        if warning:
            print(f"⚠️  {warning}")
        if password and show_password:
            ForgeAccounts.show_password_once(password)
        return True

    @classmethod
    def _setup_preflight(cls) -> bool | None:
        """Handle the nodes that run no forge before anything is prepared or started."""
        from dreamference.advisor.serve_only import AdvisorServeOnly

        if refusal := cls.primary_refusal():
            print(f"💡 {refusal}")
            if not cls._retire_secondary():
                return False
            cls.last_outcome = OFF
            return True
        if not ForgeSettings.enabled():
            print(
                "💡 The forge is off on this node ([forge] enabled = false or DREAMFERENCE_FORGE=0)."
            )
            cls.last_outcome = OFF
            return True
        if AdvisorServeOnly.on():
            cls.last_outcome = OFF
            return cls._off_on_an_advisor_machine()
        return None

    @classmethod
    def _started(cls, role: str) -> bool:
        """Start the forge in its role and wait until it answers; `last_failure` says why not."""
        try:
            cls._refresh_legacy_unit()
        except OSError as error:
            return cls._not_published(str(error))
        cls.install_units()
        refusal = ForgeContainer.foreign_refusal()
        if refusal:
            return cls._not_published(refusal)
        started = cls._start_as(role)
        if started is None:
            return cls._not_published(ROLE_CHANGED)
        if started.returncode != 0 or not ForgeContainer.wait_until_answering(180):
            print(f"❌ The forge did not start: `journalctl --user -u {UNIT}` says why.")
            unreachable = started.returncode != 0 and BUS_ERROR in (started.stderr or "").lower()
            cls.last_failure = (
                "the user's systemd is not reachable (no user session or XDG_RUNTIME_DIR)"
                if unreachable
                else f"the user unit {UNIT} did not start"
                if started.returncode != 0
                else f"the forge's container did not answer; `journalctl --user -u {UNIT}` says why"
            )
            return False
        return True

    @classmethod
    def _not_published(cls, reason: str) -> bool:
        """End a set-up that must not announce its role; always False."""
        cls.last_failure = reason
        print(f"❌ {reason}")
        return False

    @classmethod
    def _prepared_role(cls) -> str | None:
        """Bring the forge's image and network here and settle the role, before anything starts.

        Returns:
            str | None: The role, or None with `last_failure` set.
        """
        if not ForgeContainer.ensure_image() or not ForgeContainer.ensure_network():
            print(
                "❌ The forge's image or network could not be prepared; the node works without the forge."
            )
            cls.last_failure = (
                ForgeContainer.fetch_refusal()
                or "the forge's docker image or network could not be prepared"
            )
            return None
        try:
            role = cls.decide_role()
        except ForgeStateError as error:
            cls.last_failure, cls.last_outcome = str(error), REFUSED
            print(f"❌ {error}")
            return None
        if role is None:
            cls.last_failure, cls.last_outcome = WAITS, WAITING
            print(f"⚠️  This node's forge waits: {WAITS}.")
        return role

    @classmethod
    def _off_on_an_advisor_machine(cls) -> bool:
        """Keep the forge off beside an advisor model; it starts when the advisor's setup ends.

        Returns:
            bool: False when it could not be stopped.
        """
        from dreamference.advisor.serve_only import RECORD_HERE, AdvisorServeOnly

        if ForgeSettings.role() == ROLE_RECORD:
            print(f"⚠️  {RECORD_HERE}")
            return True
        try:
            AdvisorServeOnly().note_forge()
        except (RuntimeError, OSError) as error:
            cls.last_failure = str(error)
            print(f"❌ {error}")
            return False
        print(f"💡 {AdvisorServeOnly.refusal()}")
        return True

    @classmethod
    def stop_units(cls) -> None:
        """Stop the forge now and at every boot, and advertise it no more; its data stays.

        Raises:
            OSError: systemd did not stop it.
        """
        with ForgeSettings.state_lock():
            cls._refresh_legacy_unit()
            stopped = cls.systemctl("disable", "--now", UNIT, *TIMERS)
            if not ForgeContainer.foreign_refusal():
                cls.advertise(None)
        if stopped.returncode != 0:
            reason = (stopped.stderr or "").strip()[-300:]
            raise OSError(f"systemd did not stop the forge: {reason}")

    @classmethod
    def start_units(cls) -> None:
        """Start a forge that `stop_units` stopped, or set up one that never was.

        Raises:
            OSError: It did not start.
        """
        if cls.primary_refusal():
            if not cls._retire_secondary():
                raise OSError(cls.last_failure)
            return
        role = ForgeSettings.role()
        if role is None:
            if not cls.setup(show_password=False):
                raise OSError(cls.last_failure)
            return
        with ForgeSettings.state_lock():
            role = ForgeSettings.role()
            cls._refresh_legacy_unit()
            refusal = ForgeContainer.foreign_refusal()
            if refusal:
                raise OSError(refusal)
            started = cls.systemctl("enable", "--now", UNIT, *TIMERS)
            if started.returncode != 0:
                reason = (started.stderr or "").strip()[-300:]
                raise OSError(f"systemd did not start the forge: {reason}")
            cls.advertise(role)

    @classmethod
    def off(cls) -> int:
        """Stop the units and remove the advertisement, keeping the data (`forge off`).

        Returns:
            int: 0, or 1 when systemd did not stop them.
        """
        ForgeSettings.set_enabled(False)
        try:
            cls.stop_units()
        except OSError as error:
            print(f"❌ {error}")
            return 1
        print(
            f"✅ The forge is off; its data stays in {ForgeSettings.share_dir()}. "
            "`ragon-admin forge on` brings it back."
        )
        return 0

    @classmethod
    def on(cls, show_password: bool = True, record: tuple[str, str] | None = None) -> int:
        """Turn the forge on and set it up (`forge on`).

        Args:
            show_password: Show the owner's password when it is generated now.
            record: Node id and host name of the record, as `note_record` takes them.

        Returns:
            int: 0 when the forge runs.
        """
        from dreamference.advisor.serve_only import AdvisorServeOnly

        refusal = (
            cls._start_refusal()
            or (cls.record_refusal(record[0]) if record else "")
            or AdvisorServeOnly.refusal()
            or ForgeContainer.fetch_refusal()
        )
        if refusal:
            # Before the switch: a forge that cannot be brought here is not left turned on.
            print(f"❌ {refusal}")
            cls.last_failure = refusal
            return 1
        with ForgeSettings.state_lock():
            if ForgeSettings.role() == ROLE_MIRROR:
                print(
                    "💡 This node's old copy becomes the forge, as it was when the copying stopped. "
                    "`ragon-admin forge promote` restores the newest nightly backup where one is "
                    "kept."
                )
                ForgeSettings.update_state(
                    role=ROLE_RECORD,
                    record_node=None,
                    record_name=None,
                    record_address_at_start=None,
                )
        ForgeSettings.set_enabled(True)
        told = {"record": record} if record else {}
        return 0 if cls.setup(show_password=show_password, **told) else 1

    @classmethod
    def memory_allowance_gb(cls) -> float:
        """Return what the model server's pre-load check sets aside for the forge (§2.6).

        Returns:
            float: The cap in GB while the forge's container runs, else 0.
        """
        # A node whose forge was never set up (no role in its state file) asks docker nothing.
        if ForgeSettings.role() is None:
            return 0.0
        try:
            return MEMORY_CAP_GIB * GIB_IN_GB if ForgeContainer.host_running() else 0.0
        except (OSError, subprocess.SubprocessError):
            return 0.0

    @classmethod
    def housekeeping(cls) -> None:
        """Keep the live forge inside its storage budget."""
        from dreamference.forge.forge_storage import ForgeStorage

        for line in ForgeStorage.prune():
            print(line)

    @classmethod
    def ensure_phone(cls) -> None:
        """Keep the phone account, its token and the default branches' protection in line (§2.7)."""
        from dreamference.forge.forge_phone import ForgePhone

        try:
            for line in ForgePhone.ensure():
                print(line)
        except RuntimeError as error:
            print(f"⚠️  The phone account was not checked: {error}")

    @classmethod
    def ensure_oauth(cls) -> bool:
        """Keep the Ragon sign-in source in line (§14.2); restart the forge when it changed.

        Never fails the caller: without the primary, Forgejo keeps its local sign-in.

        Returns:
            bool: Whether the forge was restarted.
        """
        from dreamference.forge.forge_backup import ForgeBackup
        from dreamference.forge.forge_oauth_client import ForgeOauthClient

        forge_url = f"https://{cls.host_name()}.local:{WEB_PORT}{WEB_PATH}"
        restarted = False
        # A first source takes two restarts: one to trust the issuer's CA, one to load it.
        for _ in range(OAUTH_ROUNDS):
            try:
                lines, changed = ForgeOauthClient.ensure(ForgeBackup.node_id(), forge_url)
            except (OSError, RuntimeError, ValueError) as error:
                print(f"❌ Ragon sign-in to the forge was not checked: {error}")
                return restarted
            for line in lines:
                print(line)
            if not changed:
                return restarted
            if not cls.restart() or not ForgeContainer.wait_until_answering(180):
                print(
                    f"❌ The forge did not come back after a sign-in change: `journalctl --user -u {UNIT}`."
                )
                return restarted
            restarted = True
        return restarted

    @classmethod
    def tick(cls) -> int:
        """Do the ten-minute timer's work.

        Returns:
            int: 0.
        """
        if cls.primary_refusal():
            return 0 if cls._retire_secondary(tell=False) else 1
        if ForgeSettings.role() != ROLE_RECORD:
            return 0
        cls.housekeeping()
        if not ForgeContainer.running():
            return 0
        from dreamference.forge.forge_github_mirror import ForgeGithubMirror
        from dreamference.forge.forge_repositories import ForgeRepositories

        try:
            for line in ForgeRepositories.remove_push_mirrors():
                print(line)
        except RuntimeError as error:
            print(f"⚠️  Push mirrors not checked: {error}")
        if cls.rebind() or cls.ensure_oauth():
            return 0
        try:
            ForgeRepositories.install_hooks(mirror_trigger=True)
        except RuntimeError as error:
            print(f"⚠️  Hooks not refreshed: {error}")
        ForgeGithubMirror.run()
        cls.ensure_phone()
        return 0
