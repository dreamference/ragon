"""A node's side of its removal (FRONTDOOR R44): it deletes what the cluster put on it.

Its primary asks for it over the pairing's SSH key (`cluster-leave`). More than one machine may hold
a pairing key of this node, so the request is signed with the Admin key of the one primary this
node follows, like the one that installs the certificate. It names the pairing it ends, and is
refused when this node was paired again since, or has become a primary: the request may be late.

Named files are deleted, never a folder: the folders also hold the owner's own sessions, projects,
settings and models. Afterwards the machine is a node that is not paired (OP39).
"""

import hashlib
import json
import os
import re
import shutil
import sys
from pathlib import Path
from typing import Final, TextIO

from dreamference.node.cluster_generations import ClusterGenerations
from dreamference.node.cluster_tls import (
    NODE_FILE,
    PAIRED_FILE,
    TRUST_FILE,
    ClusterTls,
    ClusterTlsError,
)
from dreamference.node.node_certificate_receiver import PENDING_KEY, NodeCertificateReceiver
from dreamference.node.node_settings import PAIRING_ID, NodeSettings

UNKNOWN_PRIMARY: Final = "unknown"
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
                [
                    AccountsSecondary.machine_ca_path(primary),
                    AccountsSecondary.name_path(primary),
                    AccountsSecondary.ca_path(primary),
                ]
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
        ClusterGenerations.prune(ClusterTls.directory())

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
        """Commits the new choice before retiring any credentials of the previous membership."""
        waited = NodeSettings.unpaired()
        files = {
            path.name: stamp
            for path in (*cls.files(former), pin)
            if (stamp := cls._stamp(path)) is not None
        }
        # A renewal holding the keys lock must see the choice before it retires another key.
        record = {
            "primary": former or UNKNOWN_PRIMARY,
            "certified": certified,
            "tags": sorted(cls._retiring_tags(primary)),
            "files": files,
        }
        NodeSettings.set_pinned_primary(primary, retiring=record)
        try:
            cls.finish_retirement(pin)
        finally:
            if waited:
                NodeSettings.waiting_changed()

    @staticmethod
    def _retiring_tags(primary: str | None) -> set[str]:
        """Collects pairing and token tags, excluding the primary being kept."""
        from dreamference.node.node_serve import NodeServe

        keys = NodeServe.paired_keys()
        return (keys.keys() | NodeServe.token_tags()) - {
            tag for tag, owner in keys.items() if owner == primary
        }

    @staticmethod
    def _stamp(path: Path) -> str | None:
        """Identifies the credential at the switch without storing its contents."""
        try:
            with path.open("rb") as handle:
                info = os.fstat(handle.fileno())
                digest = hashlib.sha256(handle.read()).hexdigest()
                return f"{info.st_dev}:{info.st_ino}:{digest}"
        except FileNotFoundError:
            return None

    @classmethod
    def resume_switch(cls) -> None:
        """Resumes an interrupted role choice before discovery of another primary."""
        from dreamference.node.node_admin_runtime import NodeAdminRuntime

        if NodeSettings.retirement() is not None:
            with NodeAdminRuntime.pin_lock() as pin:
                cls.finish_retirement(pin)

    @classmethod
    def finish_retirement(cls, pin: Path) -> None:
        """Under the pin lock, finish the previous switch before another role decision."""
        from dreamference.node.key_line import TAG
        from dreamference.node.node_pairing import NODE_ID
        from dreamference.node.node_serve import NodeServe

        record = NodeSettings.retirement()
        if record is None:
            return
        target = NodeSettings.pinned_primary()
        retry = f"Run `ragon-admin node primary {target or '--self'}` again."
        former, files, tags = record.get("primary"), record.get("files"), record.get("tags")
        if not (
            isinstance(former, str)
            and NODE_ID.fullmatch(former)
            and isinstance(record.get("certified"), bool)
            and isinstance(files, dict)
            and all(
                isinstance(stamp, str) and re.fullmatch(r"[0-9]+:[0-9]+:[0-9a-f]{64}", stamp)
                for stamp in files.values()
            )
            and isinstance(tags, list)
            and all(isinstance(tag, str) and TAG.fullmatch(tag) for tag in tags)
        ):
            raise OSError(
                f"Invalid retirement record in {NodeSettings.path()}. "
                f"Restore the record from backup. {retry}"
            )
        faults = cls._retire_files(pin, former, files)
        retiring = set(tags)
        # Provisional keys hand over when the new pairing confirms (#1559).
        if record["certified"]:
            try:
                with NodeServe.keys_lock():
                    retiring.update(cls._retiring_tags(target))
            except OSError as error:
                faults.append(str(error))
        for tag in sorted(retiring) if record["certified"] else []:
            try:
                NodeServe.retire_tag(tag, target)
            except (OSError, ValueError) as error:
                faults.append(f"{tag} ({error})")
        try:
            if not faults:
                NodeSettings.write_value("retiring_primary", None)
                return
        except OSError as error:
            faults.append(str(error))
        description = ", ".join(sorted(retiring)) or "no SSH tag"
        raise OSError(
            f"Previous primary {former} may still be let in ({description}): {', '.join(faults)}. "
            f"{retry}"
        )

    @classmethod
    def _retire_files(cls, pin: Path, former: str, stamps: dict[str, str]) -> list[str]:
        faults = []
        paths = [*cls.files("" if former == UNKNOWN_PRIMARY else former), pin]
        for path in paths:
            stamp = stamps.get(path.name)
            try:
                if stamp and cls._stamp(path) == stamp:
                    path.unlink(missing_ok=True)
                if stamp and cls._stamp(path) == stamp:
                    faults.append(path.name)
            except OSError as error:
                faults.append(f"{path.name} ({error})")
        try:
            ClusterGenerations.prune(ClusterTls.directory())
        except OSError as error:
            faults.append(f"generations ({error})")
        return faults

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

        cls.finish_retirement(pin)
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
                cls.finish_retirement(pin)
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
