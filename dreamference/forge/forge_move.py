"""Restoring the forge on another node, and the disabled hand-over between nodes.

`forge promote` (specs/DREAMFERENCE_RAGON_FORGEJO.md §6.1) restores the newest backup set this node
holds and makes this node the forge's only node. Its operator runs it here, once, after the first
node is lost; it asks for a yes, or takes `--yes`, and refuses while the first node still answers.
Pushes after that set are lost from the forge, not from the agents' worktrees, which push again.

`forge move` is disabled: the forge runs on one node and has no live copy to hand over to. What is
left of it serves the forced commands of older nodes.
"""

import json
import sys
import time
from pathlib import Path
from typing import Any, Final

from dreamference.forge.forge_backup import SECRET_FILES, SET_NAME, TAKE_FAULTS, ForgeBackup
from dreamference.forge.forge_container import ForgeContainer
from dreamference.forge.forge_settings import (
    ROLE_MIRROR,
    ROLE_RECORD,
    SETTLED_RECORD,
    UNIT,
    ForgeSettings,
)
from dreamference.forge.forge_state_error import ForgeStateError

# A node id is letters, digits and this separator.
NODE_ID_SEPARATOR: Final[str] = "-"
# What `forge move` accepts for "this node" on a mirror that pulls the role over.
HERE_NAMES: Final[tuple[str, ...]] = ("here",)
HAND_OVER_TIMEOUT_S: Final[int] = 7200
# `systemctl stop`'s status for a unit that is not loaded: nothing of it runs.
UNIT_NOT_LOADED: Final[int] = 5
# What `forge promote`'s question takes as a yes.
YES_ANSWERS: Final[tuple[str, ...]] = ("y", "yes")
# Besides letters and digits, what a node id or host name may hold.
NAME_PUNCTUATION: Final[str] = "-."


class ForgeMove:
    """Moves and promotes the forge of record."""

    @classmethod
    def frozen_flag(cls) -> Path:
        """Return the file whose presence makes the push hook refuse every push.

        Returns:
            Path: The file whose presence makes the push hook refuse every push.
        """
        return ForgeSettings.data_dir() / "ragon" / "frozen"

    @classmethod
    def freeze(cls, frozen: bool) -> None:
        """Freeze or unfreeze pushes while the role moves.

        Args:
            frozen: Whether pushes are refused.
        """
        flag = cls.frozen_flag()
        if frozen:
            flag.parent.mkdir(parents=True, exist_ok=True)
            flag.write_text(str(int(time.time())))
        else:
            flag.unlink(missing_ok=True)

    @classmethod
    def restore_here(cls, folder: Path, previous: str | None) -> dict[str, Any]:
        """Make this node the forge of record from a set, because its operator asked for it.

        Neither a stored `mirror` role nor a pairing stops it: the node is the forge's only node
        from here on, and `ForgeService.primary_refusal` lets it start again.

        Args:
            folder: The set.
            previous: The node id of the record the set came from, or None.

        Returns:
            dict[str, Any]: `ok`, `differences` and `error`; `in_place` when the set is this
            node's forge already, but a later step failed.
        """
        from dreamference.advisor.serve_only import NO_FORGE, AdvisorServeOnly
        from dreamference.forge.forge_service import ForgeService

        if AdvisorServeOnly.on():
            return {"ok": False, "error": NO_FORGE}

        manifest, error = cls._take_set(folder, previous)
        if manifest is None:
            return {"ok": False, "error": error}
        ForgeService.install_units()
        ForgeService.systemctl("enable", UNIT)
        error = cls._start_restored()
        if error:
            return {"ok": False, "error": error, "in_place": True}
        differences = ForgeBackup.compare(
            manifest, ForgeSettings.data_dir() / "git" / "repositories"
        )
        problem = f"{len(differences)} refs differ" if differences else ""
        if not problem:
            problem = cls._start_timers() or ForgeService.publish(ROLE_RECORD)
        result = {"ok": not problem, "differences": differences[:50], "error": problem}
        # It runs on the set. A role or a switch that changed since is why it is not announced.
        if problem and ForgeSettings.role() == ROLE_RECORD and ForgeSettings.enabled():
            result["in_place"] = True
        return result

    @classmethod
    def _start_timers(cls) -> str:
        """Turn the restored forge's backup and upkeep timers on; say why not, or ""."""
        from dreamference.forge.forge_service import TIMERS, ForgeService

        if ForgeService.systemctl("enable", "--now", *TIMERS).returncode != 0:
            return "the restored forge timers did not start"
        return ""

    @classmethod
    def _take_set(cls, folder: Path, previous: str | None) -> tuple[dict[str, Any] | None, str]:
        """Put a set in the place of this node's data and take the record's role.

        Args:
            folder: The set.
            previous: As `restore_here` takes it.

        Returns:
            tuple[dict[str, Any] | None, str]: The set's manifest, or None and why it was not taken.
        """
        from dreamference.forge.forge_service import ForgeService

        stopping = False
        try:
            # Released before the unit starts, which writes the state itself.
            with ForgeSettings.state_lock():
                ForgeSettings.kept_state()
                stopping = True
                still = ForgeService.not_stopped()
                if still:
                    ForgeService.systemctl("start", UNIT)
                    return None, f"{still}; nothing was changed"
                manifest = cls._install_or_undo(folder, previous)
        except ForgeStateError as error:
            return None, str(error)
        except OSError as error:
            # Looked up before the start, which settles what the undo could not.
            pending = ForgeBackup.swap_pending()
            ForgeService.systemctl("start", UNIT)
            if pending:
                return None, f"{error}; the forge's next start settles the unfinished restore"
            return None, f"{error}; this node's forge is as it was"
        except BaseException:
            # Ctrl-C: the data and the settings of before are back.
            if stopping:
                ForgeService.systemctl("start", UNIT)
            raise
        if manifest is None:
            ForgeService.systemctl("start", UNIT)
            return None, "the set did not restore"
        return manifest, ""

    @classmethod
    def _install_or_undo(cls, folder: Path, previous: str | None) -> dict[str, Any] | None:
        """As `_install_as_record`, with the settings and the data of before back when it fails."""
        # Outside the `try`: what it undoes is this restore's swap, never an earlier one's.
        ForgeBackup.settle_swap()
        try:
            return cls._install_as_record(folder, previous)
        except BaseException:
            # Cut off here, the next start finishes it.
            ForgeBackup.undo_swap()
            raise

    @classmethod
    def _install_as_record(cls, folder: Path, previous: str | None) -> dict[str, Any] | None:
        """Install a set's data and write the record's role, or leave the data of before.

        Args:
            folder: The set.
            previous: As `restore_here` takes it.

        Returns:
            dict[str, Any] | None: The set's manifest, or None when the set does not restore.

        Raises:
            OSError: A file could not be written; `ForgeBackup.undo_swap` brings the data back.
        """
        from dreamference.forge.forge_service import RESTORED_UNDER
        from dreamference.node.node_primary_only import NodePrimaryOnly

        primary = NodePrimaryOnly.primary()
        record_state = {
            "role": ROLE_RECORD,
            "record_node": None,
            "record_name": None,
            "previous_record": previous,
            "record_address_at_start": None,
            "became_record_at": int(time.time()),
            "told_record": None,
            # A damaged key names no primary; the set's node is the one it was paired with.
            RESTORED_UNDER: primary if primary is None else primary or previous or "",
        }
        manifest, aside = ForgeBackup.install_data(folder, record_state=record_state)
        if manifest is None:
            return None
        cls._apply_record_state(record_state, aside)
        ForgeBackup.finish_swap()
        return manifest

    @classmethod
    def _apply_record_state(cls, record_state: dict[str, Any], aside: Path | None) -> None:
        """Apply the role and config of a restore, including after a cut between writes."""
        from dreamference.forge.forge_service import COPY_STOPPED_TOLD

        cls.freeze(False)
        ForgeSettings.update_state(**record_state, replaced_data=str(aside) if aside else None)
        ForgeSettings.set_enabled(True)
        ForgeSettings.secret_path(COPY_STOPPED_TOLD).unlink(missing_ok=True)

    @classmethod
    def _start_restored(cls) -> str:
        """Start the forge on the data it was given; say why it does not work, or ""."""
        from dreamference.forge.forge_repositories import ForgeRepositories
        from dreamference.forge.forge_service import ForgeService

        if ForgeService.systemctl(
            "restart", UNIT
        ).returncode != 0 or not ForgeContainer.wait_until_answering(180):
            return "the restored forge did not start"
        ForgeContainer.forgejo(["admin", "regenerate", "hooks"], timeout=600)
        try:
            ForgeRepositories.install_hooks(mirror_trigger=True)
        except RuntimeError as error:
            return f"hooks: {error}"
        return ""

    @classmethod
    def serve_restore(cls, name: str, previous: str | None) -> int:
        """Restore a received set here (the forced command's `forge-restore <set> [<previous>]`).

        Args:
            name: A set this node received.
            previous: The sending record's node id.

        Returns:
            int: 0 when this node is now the record with every ref, 1 otherwise, 2 when refused.
        """
        folder = ForgeBackup.received_dir() / name
        if not SET_NAME.fullmatch(name) or not folder.is_dir():
            print(json.dumps({"ok": False, "error": "no such backup set here"}))
            return 2
        if previous is not None and not all(
            c.isalnum() or c == NODE_ID_SEPARATOR for c in previous
        ):
            print(json.dumps({"ok": False, "error": "not a node id"}))
            return 2
        result = cls._restore_unasked(folder, previous)
        print(json.dumps(result))
        return 0 if result["ok"] else 1

    @classmethod
    def _restore_unasked(cls, folder: Path, previous: str | None) -> dict[str, Any]:
        """Restore for another node's request, which never turns a paired node into the forge.

        Args:
            folder: The set.
            previous: The node id of the record the set came from, or None.

        Returns:
            dict[str, Any]: `restore_here`'s answer.
        """
        from dreamference.advisor.serve_only import AdvisorServeOnly
        from dreamference.forge.forge_service import ForgeService

        refusal = None if AdvisorServeOnly.on() else ForgeService.primary_refusal()
        return {"ok": False, "error": refusal} if refusal else cls.restore_here(folder, previous)

    @classmethod
    def become_mirror(cls, record_node: str, record_name: str) -> bool:
        """Do this node's half of the flip: move data and secrets aside, start a fresh mirror.

        Args:
            record_node: The new record's node id.
            record_name: Its name.

        Returns:
            bool: True when the fresh mirror is set up. A forge that does not stop keeps its data
            and its role.
        """
        from dreamference.forge.forge_service import ForgeService

        try:
            # Released before the setup, which starts the unit.
            with ForgeSettings.state_lock():
                if not cls._set_aside(record_node, record_name):
                    return False
        except ForgeStateError as error:
            print(f"❌ {error}")
            return False
        return ForgeService.setup(show_password=False)

    @classmethod
    def _set_aside(cls, record_node: str, record_name: str) -> bool:
        """Stop the forge, move its data and secrets aside and keep the mirror role.

        `become_mirror` holds the state lock.

        Args:
            record_node: The new record's node id.
            record_name: Its name.

        Returns:
            bool: False when the forge did not stop.

        Raises:
            ForgeStateError: The state file cannot be read; nothing was changed.
        """
        from dreamference.forge.forge_service import ForgeService

        ForgeSettings.kept_state()
        still = ForgeService.not_stopped()
        if still:
            ForgeService.systemctl("start", UNIT)
            print(f"❌ {still}, so this node keeps its data and its role.")
            return False
        stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())
        data = ForgeSettings.data_dir()
        if data.exists():
            data.rename(data.with_name(f"data.record-{stamp}"))
        for key in SECRET_FILES:
            path = ForgeSettings.secret_path(key)
            if path.exists():
                path.rename(path.with_name(f"{key}.record-{stamp}"))
        ForgeSettings.update_state(
            role=ROLE_MIRROR,
            record_node=record_node,
            record_name=record_name,
            previous_data=str(data.with_name(f"data.record-{stamp}")),
            mirrors_synced_at=None,
            **{SETTLED_RECORD: record_node},
        )
        return True

    @staticmethod
    def names_this_node(name: str | None) -> bool:
        """Whether a target names this node: `here`, its host name or its own node id.

        Admin offers node ids, this node's own among them, and no node is paired with itself.
        """
        from dreamference.forge.forge_service import ForgeService
        from dreamference.node.node_identity import NodeIdentity

        if not name:
            return False
        return name in HERE_NAMES or name in (ForgeService.host_name(), NodeIdentity.read())

    @classmethod
    def move(cls, name: str | None, back: bool = False) -> int:
        """Move the forge of record (`forge move <node>` and `forge move --back`).

        Args:
            name: The target node (paired), or None with `back`.
            back: Move to the node the role came from.

        Returns:
            int: 0 when the target is the record with every ref, 1 otherwise.
        """
        if ForgeSettings.role() == ROLE_MIRROR and (back or cls.names_this_node(name)):
            return cls.pull_here()
        if ForgeSettings.role() != ROLE_RECORD:
            print(
                "❌ This node is not the forge of record: run `forge move <node>` there, or `forge move here` "
                "(or `--back`) on the node that takes the role."
            )
            return 1
        target = cls.move_target(name, back)
        if target is None:
            return 1
        target_name = target.get("name") or target["node"]
        print(f"🧊 Freezing pushes and backing up for the move to {target_name}…")
        cls.freeze(True)
        folder = cls.send_set(target, target_name)
        if folder is None:
            return 1
        answer = cls.restore_on(target, folder)
        if not answer.get("ok"):
            cls.freeze(False)
            print(
                f"❌ The move stopped: {answer.get('error')}. This node is still the forge of record, unfrozen."
            )
            return 1
        return cls.follow(target["node"], target_name)

    @classmethod
    def follow(cls, record_node: str, record_name: str) -> int:
        """The end of a move from here: this node becomes the new record's mirror.

        Args:
            record_node: The new record's node id.
            record_name: Its name.

        Returns:
            int: 0 when this node is the new record's mirror, 1 otherwise.
        """
        from dreamference.forge.forge_mirrors import ForgeMirrors

        if not cls.become_mirror(record_node, record_name):
            print(f"❌ {record_name} is the forge of record, but this node is not its mirror yet.")
            return 1
        ForgeMirrors.sync()
        print(
            f"✅ {record_name} is the forge of record; this node is a mirror of it. Its old data is kept beside "
            "the new (30 days for `forge move --back`)."
        )
        return 0

    @classmethod
    def move_target(cls, name: str | None, back: bool) -> dict[str, Any] | None:
        """Find the paired node a move goes to, saying why when there is none.

        Args:
            name: The target node, or None with `back`.
            back: Move to the node the role came from.

        Returns:
            dict[str, Any] | None: The target's pairing record, or None.
        """
        from dreamference.node.node_pairing import NodePairing

        if back:
            name = ForgeSettings.state().get("previous_record")
            if not name:
                print(
                    "❌ The role never moved here from another node; `forge move <node>` names one."
                )
                return None
        target = NodePairing.find(name or "")
        if target is None:
            print(f"❌ {name} is not a paired node (`ragon-admin node add {name}` first).")
        return target

    @classmethod
    def take_frozen(cls) -> Path | None:
        """Take the set of a move, and unfreeze pushes when there is none.

        Returns:
            Path | None: The set, or None when it was not taken or would not restore.
        """
        try:
            folder = ForgeBackup.take()
        except TAKE_FAULTS as fault:
            # Standard output is the set's own stream in a hand-over.
            sys.stderr.write(f"❌ No set was taken: {fault}\n")
            folder = None
        if folder is None:
            cls.freeze(False)
        return folder

    @classmethod
    def send_set(cls, target: dict[str, Any], target_name: str) -> Path | None:
        """Take a fresh set and send it to the target and one more paired node.

        Pushes are unfrozen again when the set does not reach the target.

        Args:
            target: The target's pairing record.
            target_name: The target's name.

        Returns:
            Path | None: The set, or None when it was not taken or did not reach the target.
        """
        from dreamference.node.node_pairing import NodePairing

        folder = cls.take_frozen()
        if folder is None:
            return None
        others = [record for record in NodePairing.paired() if record["node"] != target["node"]]
        if not ForgeBackup.send(folder, target):
            cls.freeze(False)
            print(f"❌ The set did not reach {target_name}; nothing changed.")
            return None
        # The first that takes it: an advisor machine refuses.
        second = next((r for r in others if ForgeBackup.send(folder, r)), None)
        kept = [target_name] + ([second.get("name") or second["node"]] if second else [])
        print(f"📦 {folder.name} is on {', '.join(kept)}. {target_name} restores it…")
        return folder

    @classmethod
    def restore_on(cls, target: dict[str, Any], folder: Path) -> dict[str, Any]:
        """Have the target restore the set and take the role.

        Args:
            target: The target's pairing record.
            folder: The set, already sent to the target.

        Returns:
            dict[str, Any]: The target's answer: `ok`, and `error` when it failed.
        """
        from dreamference.node.node_pairing import NodePairing

        result = NodePairing.run(target, f"forge-restore {folder.name} {ForgeBackup.node_id()}")
        try:
            return json.loads(result.stdout.strip().splitlines()[-1])
        except (ValueError, IndexError):
            return {
                "ok": False,
                "error": (result.stderr or result.stdout).strip()[-300:] or "no answer",
            }

    @classmethod
    def pull_here(cls) -> int:
        """Pull the role from the forge of record to this mirror (`forge move here` / `--back`).

        For a node the record is not paired with but which is paired with the record: the record
        freezes and streams a fresh set back (`forge-hand-over`), this node restores it and checks
        every ref, then the record becomes a mirror of this node (`forge-become-mirror`). Anything
        wrong and the record is unfrozen (`forge-unfreeze`) and keeps the role.

        Returns:
            int: 0 when this node is the record with every ref, 1 otherwise.
        """
        from dreamference.advisor.serve_only import NO_FORGE, AdvisorServeOnly
        from dreamference.forge.forge_mirrors import ForgeMirrors
        from dreamference.forge.forge_service import ForgeService
        from dreamference.node.node_pairing import NodePairing

        if AdvisorServeOnly.on():
            print(f"❌ The role cannot move here: {NO_FORGE}.")
            return 1
        state = ForgeSettings.state()
        record = NodePairing.find(state.get("record_node") or "")
        if record is None:
            print(
                "❌ This node is not paired with the forge of record; run `forge move <this node>` there."
            )
            return 1
        record_name = record.get("name") or record["node"]
        print(f"🧊 {record_name} freezes pushes and hands a fresh backup over…")
        folder = cls.receive_hand_over(record)
        if folder is None:
            NodePairing.run(record, "forge-unfreeze")
            return 1
        result = cls.restore_here(folder, record["node"])
        if not result.get("ok"):
            print(
                f"❌ The move stopped: {result.get('error')}. {record_name} keeps the role, unfrozen."
            )
            NodePairing.run(record, "forge-unfreeze")
            cls.become_mirror(record["node"], record_name)
            return 1
        answer = NodePairing.run(
            record, f"forge-become-mirror {ForgeBackup.node_id()} {ForgeService.host_name()}"
        )
        if answer.returncode != 0:
            print(
                f"⚠️  {record_name} did not confirm it is a mirror now: {(answer.stderr or '').strip()[-300:]}"
            )
        ForgeMirrors.sync()
        print(f"✅ This node is the forge of record again; {record_name} is a mirror of it.")
        return 0

    @classmethod
    def receive_hand_over(cls, record: dict[str, Any]) -> Path | None:
        """Ask the record for a fresh set and store it with the received ones.

        Args:
            record: The record's pairing record.

        Returns:
            Path | None: The set, or None when none arrived.
        """
        import subprocess
        import tarfile
        import tempfile

        from dreamference.node.node_pairing import NodePairing

        try:
            command = NodePairing.ssh_command(record, "forge-hand-over")
        except LookupError as error:
            print(f"❌ {error}")
            return None
        root = ForgeBackup.received_dir()
        root.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryFile(dir=root) as spool:
            try:
                result = subprocess.run(
                    command,
                    stdout=spool,
                    stderr=subprocess.PIPE,
                    timeout=HAND_OVER_TIMEOUT_S,
                    check=False,
                )
            except (subprocess.TimeoutExpired, OSError) as error:
                print(f"❌ The record did not hand a set over: {error}")
                return None
            if result.returncode != 0:
                print(
                    f"❌ The record did not hand a set over: {result.stderr.decode(errors='replace')[-300:]}"
                )
                return None
            spool.seek(0)
            try:
                with tarfile.open(fileobj=spool, mode="r") as archive:
                    name = archive.getnames()[0].split("/", 1)[0]
            except (tarfile.TarError, IndexError):
                print("❌ The record's answer was not a backup set.")
                return None
            spool.seek(0)
            if ForgeBackup.receive(name, spool) != 0:
                return None
        return root / name

    @classmethod
    def serve_hand_over(cls) -> int:
        """Freeze, take a set and stream it to standard output (the forced command's `forge-hand-over`).

        Returns:
            int: 0 when the set was written, 1 otherwise (and pushes unfrozen).
        """
        import subprocess

        if ForgeSettings.role() != ROLE_RECORD:
            sys.stderr.write("this node is not the forge of record\n")
            return 1
        cls.freeze(True)
        folder = cls.take_frozen()
        if folder is None:
            return 1
        sys.stdout.flush()
        packed = subprocess.run(
            ["tar", "-C", str(folder.parent), "-cf", "-", folder.name],
            stdout=sys.stdout.buffer,
            check=False,
        )
        if packed.returncode != 0:
            cls.freeze(False)
            return 1
        return 0

    @classmethod
    def serve_become_mirror(cls, node_id: str, name: str) -> int:
        """Become a mirror of the node that took the role (the forced command's `forge-become-mirror`).

        Args:
            node_id: The new record's node id.
            name: Its name.

        Returns:
            int: 0, or 2 when refused.
        """
        if not all(c.isalnum() or c in NAME_PUNCTUATION for c in node_id + name):
            sys.stderr.write("not a node id and name\n")
            return 2
        if ForgeSettings.role() != ROLE_RECORD or not cls.frozen_flag().exists():
            sys.stderr.write("refused: this node is not a frozen forge of record\n")
            return 2
        return 0 if cls.become_mirror(node_id, name) else 1

    @classmethod
    def promote(cls, name: str | None, yes: bool = False) -> int:
        """Restore the newest backup set here and make this node the forge's only node.

        Nothing does this by itself: it asks once, or takes `--yes`, and refuses while the first
        node of before still answers.

        Args:
            name: None, or this machine's name; another node restores on its own terminal.
            yes: The operator confirmed already.

        Returns:
            int: 0 when this node is the record with every ref of the set.
        """
        from dreamference.forge.forge_first_node import ForgeFirstNode

        folder = cls._set_to_restore(name)
        if folder is None:
            return 1
        known = ForgeFirstNode.known(folder)
        label, answering = ForgeFirstNode.look(known)
        if answering:
            commands = ForgeFirstNode.hand_over()
            print(
                f"❌ {answering} still answers, so nothing was restored: two forges would take "
                f"pushes.\n{commands}"
                if commands
                else f"❌ {answering}, the forge's node until now, still answers, so nothing was "
                "restored: two forges would take pushes. Turn that machine off first."
            )
            return 1
        if not yes and not cls._confirmed(folder.name, label):
            return 1
        print(f"⬆️  Restoring {folder.name} on this node…")
        result = cls.restore_here(folder, known[0] if known else None)
        if result.get("in_place"):
            # Its operator chose this node, so its backup and upkeep run; a move is given back.
            cls._tell_not_ready(folder.name, result["error"], cls._start_timers())
            return 1
        if not result.get("ok"):
            print(f"❌ Restore failed: {result.get('error')}")
            return 1
        print(
            "✅ Restored. Pushes made after that backup must be pushed again from the worktrees that made them."
        )
        if label:
            print(
                f"💡 If {label} comes back, run `ragon-admin forge off` there: this node is the forge now."
            )
        _, warning = ForgeBackup.destination_warning()
        if warning:
            print(f"⚠️  {warning}")
        return 0

    @staticmethod
    def _tell_not_ready(name: str, error: str, timers: str) -> None:
        """Say that the restored set is in place although a later step failed.

        Args:
            name: The set.
            error: What does not work.
            timers: Why the timers are off, or "".
        """
        print(f"⚠️  {name} is in place and this node is the forge now, but {error}.")
        if timers:
            print(f"⚠️  Its nightly backup is off: {timers}.")
        # Its push hooks may be missing, so no other node is sent here yet.
        print(
            "💡 It is not announced to other nodes. Run `ragon-admin forge on` to finish; "
            "`journalctl --user` says what went wrong."
        )

    @classmethod
    def _set_to_restore(cls, name: str | None) -> Path | None:
        """Find the set `promote` restores, or say why this machine restores none.

        Args:
            name: The node the operator named.

        Returns:
            Path | None: The set (`ForgeFirstNode.set_to_restore`), or None after saying why not.
        """
        from dreamference.advisor.serve_only import NO_FORGE, AdvisorServeOnly
        from dreamference.forge.forge_first_node import ForgeFirstNode

        if name and not cls.names_this_node(name):
            print("❌ Run `ragon-admin forge promote` on that node itself.")
            return None
        if AdvisorServeOnly.on():
            print(f"❌ Nothing was restored: {NO_FORGE}.")
            return None
        folder = ForgeFirstNode.set_to_restore()
        if folder is None:
            commands, moved = ForgeFirstNode.hand_over(), ForgeFirstNode.moved_to()
            whose = f" of {moved['name']}, which had the forge," if moved else ""
            print(
                f"❌ This node holds no backup set{whose} to restore.\n{commands}"
                if commands
                else "❌ This node holds no backup set to restore. Run `ragon-admin forge promote` on "
                "the node that holds the nightly backup."
            )
            return None
        return folder

    @classmethod
    def _confirmed(cls, name: str, first: str) -> bool:
        """Ask once whether this node becomes the forge's only node.

        Args:
            name: The set to restore.
            first: What to call the first node of before; empty when the set is this node's own.

        Returns:
            bool: Whether somebody at the terminal said yes.
        """
        if not sys.stdin.isatty():
            print("❌ Nothing was restored: nobody is here to confirm it. Repeat it with `--yes`.")
            return False
        replaced = f" instead of {first}" if first else ""
        try:
            answer = input(
                f"Restore {name} here and make this node the forge's only node{replaced}? "
                "Pushes since that backup are not in it. [y/N] "
            )
        except EOFError:
            answer = ""
        if answer.strip().lower() in YES_ANSWERS:
            return True
        print("❌ Nothing was restored.")
        return False

    @classmethod
    def serve_promote(cls) -> int:
        """Promote this node from its newest set (the forced command's `forge-promote`).

        Returns:
            int: 0 when this node is now the record.
        """
        folder = ForgeBackup.latest()
        if folder is None:
            print(json.dumps({"ok": False, "error": "no backup set on this node"}))
            return 1
        result = cls._restore_unasked(folder, None)
        print(json.dumps(result))
        sys.stdout.flush()
        return 0 if result["ok"] else 1
