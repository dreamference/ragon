"""A node's side of its removal (FRONTDOOR R44): it deletes what the cluster put on it.

Its primary asks for it over the pairing's SSH key (`cluster-leave`). More than one machine may hold
a pairing key of this node, so the request is signed with the Admin key of the one primary this
node follows, like the one that installs the certificate. It names the pairing it ends, and is
refused when this node was paired again since, or has become a primary: the request may be late.

Named files are deleted, never a folder: the folders also hold the owner's own sessions, projects,
settings and models. Afterwards the machine is a node that is not paired (OP39).
"""

import json
import shutil
import sys
from pathlib import Path
from typing import Final, TextIO

from dreamference.node.cluster_tls import (
    NODE_FILE,
    PAIRED_FILE,
    TRUST_FILE,
    ClusterTls,
    ClusterTlsError,
)
from dreamference.node.node_certificate_receiver import PENDING_KEY, NodeCertificateReceiver
from dreamference.node.node_settings import PAIRING_ID, NodeSettings

OTHER_PAIRING: Final[str] = "this node was paired again since"
# Short, for the primary shows the end of what the node said, and asks again by itself.
STAGE_UNPROVEN: Final[str] = (
    "its Advisor stage has no matching record; run `ragon-admin advisor remove` on it"
)
LEAVE_PURPOSE: Final[str] = "ragon-cluster-leave-v1"
MAX_BYTES: Final[int] = 64 * 1024
COMPLETION_FILE: Final[str] = "pairing-completion.json"


class NodeLeave:
    """Takes this machine out of its cluster."""

    @classmethod
    def files(cls, primary: str) -> list[Path]:
        """Returns the files that hold the cluster's secrets here.

        Args:
            primary: The id of the primary; empty when the pin of an earlier release names none.
        """
        from dreamference.accounts.accounts_secondary import AccountsSecondary
        from dreamference.node.service_key import ServiceKey

        tls = ClusterTls.directory()
        return [
            tls / NODE_FILE,
            tls / PENDING_KEY,
            tls / TRUST_FILE,
            tls / PAIRED_FILE,
            ServiceKey.path(),
            NodeSettings.path().with_name(COMPLETION_FILE),
            *(
                [AccountsSecondary.machine_ca_path(primary), AccountsSecondary.ca_path(primary)]
                if primary
                else []
            ),
        ]

    @classmethod
    def clear_credentials(cls, pin: Path, primary: str = "") -> None:
        """Deletes the old cluster's credentials while the caller still holds its pin lock."""
        from dreamference.node.node_admin_runtime import NodeAdminRuntime

        primary = primary or NodeSettings.pinned_primary() or ""
        if not primary and pin.is_file():
            try:
                primary = NodeAdminRuntime.read_pin(pin)[0]
            except ValueError:
                primary = ""
        for path in cls.files(primary):
            path.unlink(missing_ok=True)

    @classmethod
    def end_for_primary(cls, pin: Path, former: str = "", *, revoke_keys: bool = True) -> None:
        """Ends incoming pairings before switching primaries, promoting or sealing a move."""
        from dreamference.node.node_serve import NodeServe

        if revoke_keys:
            NodeServe.revoke_all()
        cls.clear_credentials(pin, former)
        pin.unlink(missing_ok=True)

    @classmethod
    def change_primary(cls, pin: Path, former: str, primary: str, *, certified: bool) -> None:
        """Ends the previous membership under the pin lock, restoring it if the change fails."""
        from dreamference.node.move_primary import MovePrimary
        from dreamference.node.node_serve import NodeServe
        from dreamference.node.service_key import is_private_path

        paths = [*cls.files(former), pin, NodeSettings.path()]
        if certified:
            paths.extend((NodeServe.authorized_keys(), NodeServe.wipe_tokens()))
        before = {
            path: (path.read_bytes(), path.stat().st_mode & 0o777, is_private_path(path))
            for path in paths
            if path.is_file()
        }
        try:
            # An SSH setup that never certified (or whose certificate was withdrawn)
            # hands over its SSH keys only when the replacement pairing confirms.
            cls.end_for_primary(pin, former, revoke_keys=certified)
            NodeSettings.set_pairing("")
            NodeSettings.set_pinned_primary(primary)
        except BaseException:
            for path, (data, mode, private) in before.items():
                if not path.is_file() or path.read_bytes() != data:
                    MovePrimary.write(path, data, mode, private=private)
            NodeSettings.put_back()
            raise

    @classmethod
    def leave(cls, pin: Path, key_tag: str) -> None:
        """Stops the advisor stage, deletes the cluster's secrets and stops following its primary.

        The pin and then the primary's SSH key go last: until then the primary can ask again.

        Args:
            pin: The primary's Admin key, under the pin lock. Without one only the rest is done.
            key_tag: The tag of the primary's pairing key.

        Raises:
            StageStopError: The stage does not stop, or nothing proves whether it was set up with
                that primary (`StageUnprovenError`); nothing was deleted.
            OSError: Something could not be deleted.
        """
        from dreamference.node.node_serve import NodeServe

        with NodeServe.stage_ended(key_tag):
            cls._forget_cluster(pin)
            NodeSettings.set_pairing("")
            NodeServe.drop_push(key_tag)

    @classmethod
    def _forget_cluster(cls, pin: Path) -> None:
        from dreamference.accounts.accounts_migrate import AccountsMigrate
        from dreamference.node.move_primary import STATE_DIR

        if pin.is_file():
            cls.clear_credentials(pin)
            # Copies of accounts and signing keys that a move of the primary left here.
            copies = Path.home() / STATE_DIR
            if copies.is_dir():
                shutil.rmtree(copies)
            NodeSettings.clear_pinned_primary()
            # The accounts service holds answers of the primary in memory until it restarts.
            AccountsMigrate.advertise()
            AccountsMigrate.follow_role()
            pin.unlink()

    @classmethod
    def _check(cls, sent: object, pin: Path) -> None:
        """Checks under the pin lock that the primary ends the pairing this node has now.

        Raises:
            ClusterTlsError: Naming why it is refused.
        """
        from dreamference.node.node_admin_runtime import NodeAdminRuntime

        fields = sent if isinstance(sent, dict) else {}
        pairing = fields.get(PAIRING_ID, "")
        if not isinstance(pairing, str):
            raise ClusterTlsError("malformed request")
        NodeCertificateReceiver.check_signed(
            fields.get("token"), LEAVE_PURPOSE, NodeCertificateReceiver.digest(pairing, "")
        )
        bound, follows = NodeAdminRuntime.read_pin(pin)[0], NodeSettings.pinned_primary()
        if not (NodeSettings.primary_unchosen() or (follows and follows == (bound or follows))):
            raise ClusterTlsError("this machine does not follow that primary any more")
        if pairing != NodeSettings.pairing():
            raise ClusterTlsError(OTHER_PAIRING)

    @classmethod
    def serve(cls, source: TextIO, key_tag: str) -> int:
        """Answers `cluster-leave` over the pairing's SSH connection.

        Returns:
            int: 0 when this machine left its cluster, 1 when not (the reason is on standard error).
        """
        from dreamference.advisor.stage_unproven_error import StageUnprovenError
        from dreamference.node.node_admin_runtime import NodeAdminRuntime
        from dreamference.node.node_primary_only import CLOSED

        try:
            sent = json.loads(source.read(MAX_BYTES))
            with NodeAdminRuntime.pin_lock() as pin:
                # Without a pin and a role this node has left already, but for the caller's own
                # SSH key, which any caller may give up (`unpair`).
                if (
                    pin.exists()
                    or not NodeSettings.primary_unchosen()
                    or (NodeSettings.pairing() and not NodeSettings.unpaired())
                    or NodeSettings.read_value(CLOSED) is True
                    or any(path.exists() for path in cls.files(""))
                ):
                    cls._check(sent, pin)
                cls.leave(pin, key_tag)
        except (ClusterTlsError, OSError, ValueError) as error:
            why = STAGE_UNPROVEN if isinstance(error, StageUnprovenError) else error
            sys.stderr.write(f"This node did not leave its cluster: {why}\n")
            return 1
        sys.stdout.write("left\n")
        return 0
