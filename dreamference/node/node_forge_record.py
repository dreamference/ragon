"""Telling a provisioned machine who holds the forge of record (dreamference/ragon-tracker#4079).

A new machine never decides that alone: the provisioning machine names the record when it enables
the node, and again on every later run while the machine is not a mirror yet. Ragon releases up to
0.9.11.1 have no command that takes the name, and their `node enable` and `forge on` make a machine
that sees no record announced a second one. Such a machine is enabled without its forge, gets the
mirror plan over its pairing, which those releases keep, and only then turns its forge on.
"""

import json
import sys
from typing import TYPE_CHECKING, Final

from dreamference.node.fleet_probe import FleetProbe
from dreamference.node.fleet_session import FleetSession

if TYPE_CHECKING:
    from dreamference.node.node_provisioner import NodeProvisioner

PRESENT: Final[str] = "1"
MIRROR: Final[str] = "mirror"
STATE_FILE: Final[str] = "forge_state"
STATE_ROLE: Final[str] = "forge_role"
STATE_RECORD: Final[str] = "forge_record"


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
    def takes_a_record(session: FleetSession) -> bool:
        """Tell whether the machine's Ragon has the command that takes the record's name.

        Args:
            session: Its open session.

        Returns:
            bool: False for a release whose `node enable` and `forge on` decide alone.
        """
        return session.run_admin(["forge", "follow", "--help"]).returncode == 0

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
            list[str]: At most one line; none when the machine mirrors a record or holds this one.
        """
        state, (node, name) = self.provisioner._state(host), self.record()
        if self.has_no_forge(host) or state.get(STATE_ROLE) == MIRROR:
            return []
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
        """Name the record to a machine that does not mirror one yet, once it is paired.

        Args:
            host: The machine.
            session: Its open session.

        Returns:
            bool: False when its state could not be read. A machine whose forge does not take the
            record is named, and works without it.
        """
        if self.has_no_forge(host):
            return True
        if not self.provisioner._reprobe(host, session):
            return False
        state, (node, name) = self.provisioner._state(host), self.record()
        if node is None and not state.get(STATE_ROLE):
            self.waits(host)
        # A mirror follows the record's own plan, also to another record.
        elif node not in (None, state.get("node_id")) and state.get(STATE_ROLE) != MIRROR:
            self._name(host, session, str(node), name)
        return True

    def _name(self, host: str, session: FleetSession, node: str, name: str) -> None:
        """Name the record in the way the machine's Ragon takes it.

        Args:
            host: The machine.
            session: Its open session.
            node: The record's node id.
            name: Its host name, when known.
        """
        if not self.takes_a_record(session):
            self._through_the_plan(host, session, node)
            return
        answer = session.run_admin(
            ["forge", "follow", node, *(["--name", name] if name else [])], docker=True
        )
        if answer.returncode == 0:
            self.provisioner._done(host, f"its forge mirrors {name or node}")
        else:
            reason = (answer.stdout or answer.stderr or "").strip()[-300:]
            _say(f"⚠️  {host}: its forge does not mirror {name or node}: {reason}")

    def _through_the_plan(self, host: str, session: FleetSession, node: str) -> None:
        """Make a machine with an older Ragon a mirror before its forge first starts.

        Its answer is not asked: that Ragon keeps the role and then reports the forge it lacks. Its
        state file says what it kept, and without the mirror role its forge is never turned on.

        Args:
            host: The machine.
            session: Its open session.
            node: The record's node id.
        """
        from dreamference.forge.forge_mirrors import ForgeMirrors
        from dreamference.forge.forge_serve import APPLY
        from dreamference.node.node_pairing import NodePairing

        state = self.provisioner._state(host)
        if state.get(STATE_ROLE) or state.get(STATE_FILE) == PRESENT:
            # That Ragon would write over a state file it cannot read.
            self._stays(host, "its Ragon cannot change the role it has; it needs a newer one")
            return
        paired = self.provisioner.results[host].get("paired_record")
        plan = ForgeMirrors.fetch_plan()
        if paired is None or plan is None or plan.get("record_node") != node:
            self._stays(host, "the forge of record gave no mirror plan")
            return
        NodePairing.run(paired, APPLY, input_text=json.dumps(plan))
        if not self.provisioner._reprobe(host, session):
            return
        state = self.provisioner._state(host)
        if (state.get(STATE_ROLE), state.get(STATE_RECORD)) != (MIRROR, node):
            self._stays(host, "it did not take the mirror plan")
            return
        started = session.run_admin(["forge", "on"], docker=True)
        if started.returncode != 0:
            self._stays(host, (started.stdout or started.stderr or "").strip()[-300:])
            return
        NodePairing.run(paired, APPLY, input_text=json.dumps(plan))
        self.provisioner._done(host, f"its forge mirrors {plan.get('record_name') or node}")

    @staticmethod
    def _stays(host: str, why: str) -> None:
        _say(f"⚠️  {host}: its forge is not a mirror yet ({why}); provision it again.")
