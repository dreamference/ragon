"""Telling a provisioned machine who holds the forge of record (dreamference/ragon-tracker#4079).

A new machine never decides that alone: the provisioning machine names the record when it enables
the node, and again on every later run while the machine is not a mirror yet. Ragon releases up to
0.9.11.1 have no command that takes the name, and their `node enable` and `forge on` make a machine
that sees no record announced a second one. Such a machine is enabled without its forge, gets the
mirror plan over its pairing, which those releases keep, and only then turns its forge on.

A role in the state file is a decision, not a running forge: a set-up can end between the two. So a
machine is done only when a look at it, after the last command, shows the unit active, the container
running and the role announced. Until then every run takes the set-up up again and ends in an error.
"""

import json
import subprocess
import sys
from typing import TYPE_CHECKING, Any, Final

from dreamference.node.fleet_probe import FleetProbe
from dreamference.node.fleet_session import FleetSession

if TYPE_CHECKING:
    from dreamference.node.node_provisioner import NodeProvisioner

PRESENT: Final[str] = "1"
MIRROR: Final[str] = "mirror"
RECORD: Final[str] = "record"
STATE_FILE: Final[str] = "forge_state"
STATE_ROLE: Final[str] = "forge_role"
STATE_RECORD: Final[str] = "forge_record"
STATE_OFF: Final[str] = "forge_off"
STATE_UNIT: Final[str] = "forge_unit"
STATE_CONTAINER: Final[str] = "forge_container"
STATE_ADVERTISED: Final[str] = "forge_advertised"
STATE_REPOSITORIES: Final[str] = "forge_repositories"
NO_REPOSITORY: Final[str] = "0"
UNIT_ACTIVE: Final[str] = "active"
CONTAINER_RUNS: Final[str] = "true"
# argparse's exit code for a command it does not have.
UNKNOWN_COMMAND_EXIT: Final[int] = 2


def _say(text: str) -> None:
    sys.stdout.write(text + "\n")
    sys.stdout.flush()


class NodeForgeRecord:
    """Hands the forge of record's name to the machines of one provisioning run."""

    def __init__(self, provisioner: "NodeProvisioner") -> None:
        """Set up for one run.

        Args:
            provisioner: The run.
        """
        self.provisioner = provisioner

    @staticmethod
    def record() -> tuple[str | None, str]:
        """Say who holds the record, as this machine knows it.

        Returns:
            tuple[str | None, str]: Its node id (None when nobody is known to) and host name.
        """
        from dreamference.forge.forge_service import RECORD_UNKNOWN, ForgeService

        _, node, *name = ForgeService.record_arguments()
        return (None if node == RECORD_UNKNOWN else node), (name[1] if name else "")

    @staticmethod
    def takes_a_record(session: FleetSession) -> bool | None:
        """Tell whether the machine's Ragon has the command that takes the record's name.

        Args:
            session: Its open session.

        Returns:
            bool | None: False for a release whose `node enable` and `forge on` decide alone; None
            when the question was not answered.
        """
        code = session.run_admin(["forge", "follow", "--help"]).returncode
        return True if code == 0 else False if code == UNKNOWN_COMMAND_EXIT else None

    def runs(self, host: str) -> bool:
        """Tell whether the last look at the machine shows its forge running in the role it keeps.

        Args:
            host: The machine, probed.

        Returns:
            bool: True when the unit, the container and the announcement all say so.
        """
        state = self.provisioner._state(host)
        return (
            state.get(STATE_ROLE) in (MIRROR, RECORD)
            and state.get(STATE_UNIT) == UNIT_ACTIVE
            and state.get(STATE_CONTAINER) == CONTAINER_RUNS
            and state.get(STATE_ADVERTISED) == state.get(STATE_ROLE)
        )

    def is_off(self, host: str) -> bool:
        """Tell whether a person switched the machine's forge off.

        Args:
            host: The machine, probed.

        Returns:
            bool: Whether its config says `[forge] enabled = false`.
        """
        return self.provisioner._state(host).get(STATE_OFF) == PRESENT

    def _holds_its_own(self, host: str, node: str | None) -> bool:
        """Tell whether the machine keeps the record's role and nobody here knows another record."""
        state = self.provisioner._state(host)
        return state.get(STATE_ROLE) == RECORD and node in (None, state.get("node_id"))

    def has_no_forge(self, host: str) -> bool:
        """Tell whether this run leaves the machine's forge alone.

        Args:
            host: The machine.

        Returns:
            bool: True with `--no-forge`, and on an advisor machine, which has none.
        """
        state = self.provisioner._state(host)
        return bool(self.provisioner.options.get("no_forge")) or FleetProbe.advisor(state)

    def enable_arguments(self, host: str, session: FleetSession) -> list[str]:
        """Return what `node enable` is told about the forge.

        Args:
            host: The machine.
            session: Its open session.

        Returns:
            list[str]: The options after `node enable`; none for a machine that has a role already.
        """
        from dreamference.forge.forge_service import RECORD_UNKNOWN

        if self.provisioner.options.get("no_forge"):
            return ["--no-forge"]
        if self.provisioner._state(host).get(STATE_ROLE):
            return []
        if not self.takes_a_record(session):
            return ["--no-forge"]
        node, name = self.record()
        named = ["--forge-record-name", name] if node and name else []
        return ["--forge-record", node or RECORD_UNKNOWN, *named]

    def dry_run_changes(self, host: str) -> list[str]:
        """Name what a run would change about the machine's forge.

        Args:
            host: The machine, probed.

        Returns:
            list[str]: At most one line; none when its forge runs as it should, or is off.
        """
        state, (node, name) = self.provisioner._state(host), self.record()
        if self.has_no_forge(host) or self.is_off(host):
            return []
        if state.get(STATE_ROLE) == MIRROR or self._holds_its_own(host, node):
            return [] if self.runs(host) else ["finish setting its forge up"]
        if node is None or node == state.get("node_id"):
            return []
        return [f"make its forge a mirror of {name or node}, unless it holds repositories"]

    def waits(self, host: str) -> None:
        """Say that the machine has no forge until somebody knows the record.

        Args:
            host: The machine.
        """
        _say(
            f"⚠️  {host}: no machine is known to hold the forge of record, so its forge waits; "
            "run `ragon-admin forge on` on the one that should, then provision again."
        )

    def deliver(self, host: str, session: FleetSession) -> bool:
        """Bring the machine's forge to where it runs beside the record, once it is paired.

        Args:
            host: The machine.
            session: Its open session.

        Returns:
            bool: False when its state could not be read. A forge that is not done is named, fails
            the run at its end, and leaves the machine working without it.
        """
        if self.has_no_forge(host):
            return True
        if not self.provisioner._reprobe(host, session):
            return False
        state, (node, name) = self.provisioner._state(host), self.record()
        role = state.get(STATE_ROLE)
        # A mirror follows the record's own plan, also to another record.
        if self.runs(host) and (role == MIRROR or self._holds_its_own(host, node)):
            return self._repositories(host, session) if role == MIRROR else True
        kept = state.get(STATE_FILE) == PRESENT or state.get(STATE_REPOSITORIES) == PRESENT
        if node is None and not role and not kept:
            self.waits(host)
            return True
        takes = self.takes_a_record(session)
        if takes:
            return self._told(host, session, node, name)
        if takes is None:
            self._left(host, "the machine did not say which commands its Ragon has")
        return takes is None or self._released(host, session, node)

    def _told(self, host: str, session: FleetSession, node: str | None, name: str) -> bool:
        """Name the record to a machine that takes it, and look whether its forge runs.

        Args:
            host: The machine.
            session: Its open session.
            node: The record's node id, when known.
            name: Its host name, when known.

        Returns:
            bool: False when its state could not be read afterwards.
        """
        from dreamference.forge.forge_command import FOLLOW_OFF_EXIT, FOLLOW_WAITS_EXIT
        from dreamference.forge.forge_service import RECORD_UNKNOWN

        named = ["--name", name] if node and name else []
        answer = session.run_admin(["forge", "follow", node or RECORD_UNKNOWN, *named], docker=True)
        if answer.returncode == FOLLOW_WAITS_EXIT:
            self.waits(host)
        elif answer.returncode == FOLLOW_OFF_EXIT:
            self._stays_off(host)
        elif answer.returncode != 0:
            self._left(host, self._reason(answer))
        else:
            return self._prove(host, session)
        return True

    def _released(self, host: str, session: FleetSession, node: str | None) -> bool:
        """Set the forge of a machine with an older Ragon up, or take that up where it ended.

        That Ragon elects itself when it has no role, turns a forge on that is off, and writes over
        a state it cannot read, so none of that is left to it.

        Args:
            host: The machine.
            session: Its open session.
            node: The record's node id, when known.

        Returns:
            bool: False when its state could not be read.
        """
        state = self.provisioner._state(host)
        role = state.get(STATE_ROLE)
        if self.is_off(host):
            self._stays_off(host)
        elif not role and (
            state.get(STATE_FILE) == PRESENT or state.get(STATE_REPOSITORIES) != NO_REPOSITORY
        ):
            self._left(
                host,
                "it keeps no role that can be read, but may hold the forge of record; install a "
                "newer Ragon on it, whose `ragon-admin forge on` names the way out",
            )
        elif self._holds_its_own(host, node):
            return self._turn_on(host, session)
        elif role == RECORD:
            self._left(host, "its Ragon cannot change the role it has; it needs a newer one")
        elif node is None and not role:
            self.waits(host)
        else:
            return self._through_the_plan(host, session, node or str(state.get(STATE_RECORD)))
        return True

    def _through_the_plan(self, host: str, session: FleetSession, node: str) -> bool:
        """Make a machine with an older Ragon a mirror, then start its forge.

        The first answer to the plan is not asked: that Ragon keeps the role and then reports the
        forge it lacks. Its state file says what it kept, and without the mirror role its forge is
        never turned on. The plan's second answer, from the running forge, has to be a good one.

        Args:
            host: The machine.
            session: Its open session.
            node: The record's node id.

        Returns:
            bool: False when its state could not be read.
        """
        from dreamference.forge.forge_mirrors import ForgeMirrors

        plan = ForgeMirrors.fetch_plan()
        if plan is None or plan.get("record_node") != node or self._paired(host) is None:
            self._left(host, "the forge of record gave no mirror plan")
            return True
        self._hand_over(host, plan)
        if not self.provisioner._reprobe(host, session):
            return False
        state = self.provisioner._state(host)
        if (state.get(STATE_ROLE), state.get(STATE_RECORD)) != (MIRROR, node):
            self._left(host, "it did not take the mirror plan")
            return True
        return self._turn_on(host, session, plan)

    def _turn_on(
        self, host: str, session: FleetSession, plan: dict[str, Any] | None = None
    ) -> bool:
        """Start the forge of a machine with an older Ragon, whose role is settled.

        Args:
            host: The machine.
            session: Its open session.
            plan: The mirror plan the running forge has to take; None on the forge of record.

        Returns:
            bool: False when its state could not be read.
        """
        started = session.run_admin(["forge", "on"], docker=True)
        if started.returncode != 0:
            self._left(host, self._reason(started))
            return True
        if plan is not None:
            answer = self._hand_over(host, plan)
            if answer.returncode != 0:
                self._left(host, f"it did not mirror everything: {self._reason(answer)}")
                return True
        return self._prove(host, session)

    def _repositories(self, host: str, session: FleetSession) -> bool:
        """Hand a running mirror the plan again: an earlier run may have ended before it took it.

        Args:
            host: The machine.
            session: Its open session.

        Returns:
            bool: False when its state could not be read.
        """
        from dreamference.forge.forge_mirrors import ForgeMirrors

        plan = ForgeMirrors.fetch_plan()
        if self._paired(host) is None or (plan is None and not self._reaches_the_record()):
            _say(
                f"⚠️  {host}: its forge runs, but this machine cannot ask the forge of record, so its "
                "repositories were not checked; `ragon-admin forge mirrors sync` on the record does."
            )
            return True
        if plan is None:
            self._left(
                host,
                "it runs, but the forge of record gave no mirror plan, so its repositories were "
                "not checked; `ragon-admin forge status` on the record says why",
            )
            return True
        answer = self._hand_over(host, plan)
        if answer.returncode != 0:
            self._left(host, f"it did not mirror everything: {self._reason(answer)}")
        elif plan.get("record_node") != self.provisioner._state(host).get(STATE_RECORD):
            return self._prove(host, session)
        return True

    def _prove(self, host: str, session: FleetSession) -> bool:
        """Look at the machine again and say what its forge does now.

        Args:
            host: The machine.
            session: Its open session.

        Returns:
            bool: False when its state could not be read.
        """
        if not self.provisioner._reprobe(host, session):
            return False
        state, (node, name) = self.provisioner._state(host), self.record()
        if not self.runs(host):
            seen = ", ".join(
                f"{what} {state.get(key) or 'unknown'}"
                for what, key in (
                    ("role", STATE_ROLE),
                    ("unit", STATE_UNIT),
                    ("container running", STATE_CONTAINER),
                    ("announced", STATE_ADVERTISED),
                )
            )
            self._left(host, f"its forge is not seen running ({seen})")
        elif state.get(STATE_ROLE) == RECORD:
            self.provisioner._done(host, "its forge runs and holds the record")
        else:
            record = state.get(STATE_RECORD)
            self.provisioner._done(host, f"its forge mirrors {(record == node and name) or record}")
        return True

    @staticmethod
    def _reaches_the_record() -> bool:
        """Tell whether this machine is the forge of record, or paired with it."""
        from dreamference.forge.forge_settings import ForgeSettings
        from dreamference.node.node_pairing import NodePairing

        state = ForgeSettings.state()
        known = state.get("record_node")
        return state.get("role") == RECORD or bool(known and NodePairing.find(known))

    def _paired(self, host: str) -> dict[str, Any] | None:
        return self.provisioner.results[host].get("paired_record")

    def _hand_over(self, host: str, plan: dict[str, Any]) -> subprocess.CompletedProcess:
        from dreamference.forge.forge_serve import APPLY
        from dreamference.node.node_pairing import NodePairing

        paired = self.provisioner.results[host]["paired_record"]
        return NodePairing.run(paired, APPLY, input_text=json.dumps(plan))

    @staticmethod
    def _reason(answer: subprocess.CompletedProcess) -> str:
        said = (answer.stdout or answer.stderr or "").strip()[-300:]
        return said or f"it ended with {answer.returncode}"

    @staticmethod
    def _stays_off(host: str) -> None:
        _say(f"💡 {host}: its forge is switched off and stays off (`ragon-admin forge on` there).")

    def _left(self, host: str, why: str) -> None:
        """Name what is left to do; the run ends in an error, and the next one takes it up.

        Args:
            host: The machine.
            why: The reason, with the next step where it is not to provision again.
        """
        self.provisioner.results[host]["forge_left"] = why
        _say(f"❌ {host}: its forge is not done: {why}. Then provision it again.")
