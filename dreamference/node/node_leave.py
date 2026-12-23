"""A node's side of its removal (FRONTDOOR R44): it deletes what the cluster put on it.

Its primary asks for it over the pairing's SSH key (`cluster-leave`). More than one machine may hold
a pairing key of this node, so the request is signed with the Admin key of the one primary this
node follows, like the one that installs the certificate.

Named files are deleted, never a folder: the folders also hold the owner's own sessions, projects,
settings and models. Afterwards the machine is a node that is not paired (OP39).
"""

import json
import shutil
import sys
from pathlib import Path
from typing import Final, TextIO

from dreamference.node.cluster_tls import NODE_FILE, TRUST_FILE, ClusterTls, ClusterTlsError
from dreamference.node.node_certificate_receiver import PENDING_KEY, NodeCertificateReceiver
from dreamference.node.node_settings import NodeSettings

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
            ServiceKey.path(),
            NodeSettings.path().with_name(COMPLETION_FILE),
            *([AccountsSecondary.ca_path(primary)] if primary else []),
        ]

    @classmethod
    def leave(cls, key_tag: str) -> None:
        """Deletes the cluster's secrets and stops following its primary.

        The primary's SSH key and its pin go last: until then a leave that failed can be repeated.

        Args:
            key_tag: The tag of the primary's pairing key.

        Raises:
            OSError: Something could not be deleted.
        """
        from dreamference.accounts.accounts_migrate import AccountsMigrate
        from dreamference.node.move_primary import STATE_DIR
        from dreamference.node.node_admin_runtime import NodeAdminRuntime
        from dreamference.node.node_serve import NodeServe

        with NodeAdminRuntime.pin_lock() as pin:
            primary = NodeSettings.pinned_primary() or NodeAdminRuntime.read_pin(pin)[0]
            for path in cls.files(primary):
                path.unlink(missing_ok=True)
            # Copies of accounts and signing keys that a move of the primary left here.
            copies = Path.home() / STATE_DIR
            if copies.is_dir():
                shutil.rmtree(copies)
            NodeSettings.clear_pinned_primary()
            # The accounts service holds answers of the primary in memory until it restarts.
            AccountsMigrate.advertise()
            AccountsMigrate.follow_role()
            NodeServe.revoke_push(key_tag)
            pin.unlink(missing_ok=True)

    @classmethod
    def serve(cls, source: TextIO, key_tag: str) -> int:
        """Answers `cluster-leave` over the pairing's SSH connection.

        Returns:
            int: 0 when this machine left its cluster, 1 when not (the reason is on standard error).
        """
        try:
            sent = json.loads(source.read(MAX_BYTES))
            token = sent.get("token") if isinstance(sent, dict) else None
            NodeCertificateReceiver.check_signed(
                token, LEAVE_PURPOSE, NodeCertificateReceiver.digest("", "")
            )
            cls.leave(key_tag)
        except (ClusterTlsError, OSError, ValueError) as error:
            sys.stderr.write(f"This node did not leave its cluster: {error}\n")
            return 1
        sys.stdout.write("left\n")
        return 0
