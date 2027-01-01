"""Preview, apply and restore allowlisted host changes with a durable inverse."""

from collections.abc import Callable, Mapping
from typing import Final

from dreamference.vllm_server.setup_change import SetupChange
from dreamference.vllm_server.setup_record import (
    PENDING,
    PRESERVED,
    QUEUED,
    RESTORED,
    RESTORING,
    VERIFIED,
    SetupRecord,
    SetupValue,
)
from dreamference.vllm_server.setup_store import SetupStore
from dreamference.vllm_server.setup_target import SetupTarget

_APPLY: Final = "Apply"
_RETRY: Final = "Retry"
_RESTORE: Final = "Restore"
_ALREADY_RESTORED: Final = "Already restored"
_PRESERVE: Final = "Preserve"
_SKIP: Final = "Skip"


class HostSetupTransaction:
    """Bind confirmation to one preview and reconcile interrupted writes."""

    def __init__(
        self,
        store: SetupStore,
        targets: Mapping[str, SetupTarget],
        say: Callable[[str], None],
        *,
        boot_id: str | None = None,
    ) -> None:
        """Use the supplied typed actions and protected journal for one host."""
        self.store = store
        self.targets = targets
        self.say = say
        self.boot_id = boot_id

    def _plan(self, journal: tuple[bool, list[SetupRecord]], restore: bool) -> list[SetupChange]:
        restoring, actions = journal
        records = {record["target"]: record for record in actions}
        for key, saved in records.items():
            target = self.targets.get(key)
            if target is None or not target.valid_inverse(saved["before"], saved["after"]):
                raise ValueError("setup journal contains an unknown target or invalid value")
        if restoring and not restore:
            raise ValueError("restore was interrupted; finish restore before applying setup")

        plan: list[SetupChange] = []
        keys = reversed(records) if restore else iter(self.targets)
        for key in keys:
            record = records.get(key)
            if restore and record is not None and record["status"] in {RESTORED, PRESERVED}:
                continue
            persistent = self.targets[key].persistent_target
            dropin = records.get(persistent) if persistent is not None else None
            change = self._observe(key, record, restore, dropin)
            if change is not None:
                plan.append(change)
        return plan

    def _observe(
        self,
        key: str,
        record: SetupRecord | None,
        restore: bool,
        dropin: SetupRecord | None,
    ) -> SetupChange | None:
        target = self.targets[key]
        try:
            current = target.read()
        except (OSError, ValueError) as error:
            if record is None and target.missing_ok and isinstance(error, FileNotFoundError):
                return None
            return SetupChange(key, None, None, _SKIP, str(error))
        if record is None:
            wanted, reason = target.propose(current)
            if wanted != current and not target.valid_inverse(current, wanted):
                reason = "a valid inverse is unavailable"
            if reason:
                return SetupChange(key, current, current, _SKIP, reason)
            return SetupChange(key, current, wanted, _APPLY) if wanted != current else None
        if restore:
            return self._restore_change(key, current, record)
        return self._retry_change(key, current, record, dropin)

    def _retry_after_reboot(
        self, record: SetupRecord, current: SetupValue, dropin: SetupRecord | None
    ) -> bool:
        saved_boot = record.get("boot_id")
        if (
            record["status"] != VERIFIED
            or current != record["before"]
            or saved_boot is None
            or self.boot_id is None
            or saved_boot == self.boot_id
            or dropin is None
            or dropin["status"] not in {QUEUED, PENDING}
        ):
            return False
        persistent = self.targets[dropin["target"]]
        try:
            previous = persistent.read()
        except (OSError, ValueError):
            return False  # The drop-in's own observation reports the error.
        return previous == dropin["before"] and persistent.propose(previous) == (
            dropin["after"],
            "",
        )

    def _retry_change(
        self, key: str, current: SetupValue, record: SetupRecord, dropin: SetupRecord | None
    ) -> SetupChange | None:
        if (
            (record["status"] == QUEUED and current == record["before"])
            or (record["status"] == PENDING and current in (record["before"], record["after"]))
            or self._retry_after_reboot(record, current, dropin)
        ):
            return SetupChange(key, current, record["after"], _RETRY)
        if record["status"] == QUEUED or current != record["after"]:
            return SetupChange(key, current, current, _PRESERVE, "changed independently")
        return None

    @staticmethod
    def _restore_change(key: str, current: SetupValue, record: SetupRecord) -> SetupChange:
        if record["status"] == QUEUED:
            return SetupChange(key, current, current, _PRESERVE, "never attempted")
        if current == record["after"]:
            return SetupChange(key, current, record["before"], _RESTORE)
        if current == record["before"]:
            return SetupChange(key, current, current, _ALREADY_RESTORED)
        return SetupChange(key, current, current, _PRESERVE, "changed independently")

    def run(self, *, dry_run: bool, restore: bool, confirm: Callable[[], bool]) -> bool:
        """Display a preview, then revalidate it under the shared lock before any writes."""
        try:
            journal = self.store.load()
            restoring, _ = journal
            plan = self._plan(journal, restore)
            verb = "restore" if restore else "apply"
            self.say(
                f"Host setup preview ({verb}). Writes require administrator privileges. "
                "To restore recorded settings, use host setup --reversible --restore."
            )
            for change in plan:
                target = self.targets[change.target]
                current = "absent" if change.current is None else repr(change.current)
                wanted = "absent" if change.wanted is None else repr(change.wanted)
                detail = f" ({change.reason})" if change.reason else ""
                restart = "; restart required" if target.restart else "; no restart"
                self.say(
                    f"{change.operation} {change.target} ({target.scope}{restart}): "
                    f"{current} -> {wanted}{detail}"
                )
            actionable = any(
                change.operation != _SKIP and (restore or change.operation != _PRESERVE)
                for change in plan
            )
            if restore and restoring and not plan:
                actionable = True  # Interrupted after the last result but before clearing.
            if not actionable:
                self.say("No changes are available.")
            if dry_run:
                return True
            skipped = any(change.operation == _SKIP for change in plan)
            if not actionable:
                return not skipped
            if not confirm():
                self.say("Host setup declined or approval unavailable.")
                return True

            with self.store.locked():
                fresh = self.store.load()
                if journal != fresh or plan != self._plan(fresh, restore):
                    raise ValueError("settings changed since preview; request a fresh preview")
                _, actions = fresh
                self._execute(actions, plan, restore)
            return not skipped
        except (OSError, ValueError) as error:
            self.say(f"Host setup stopped: {error}")
            return False

    def _execute(self, actions: list[SetupRecord], plan: list[SetupChange], restore: bool) -> None:
        records = {record["target"]: record for record in actions}
        if restore:
            self.store.save(actions, restoring=True)
        new_records: list[SetupRecord] = [
            {
                "target": change.target,
                "before": change.current,
                "after": change.wanted,
                "status": QUEUED,
            }
            for change in plan
            if change.operation == _APPLY
        ]
        if new_records:
            actions.extend(new_records)
            records.update((record["target"], record) for record in new_records)
            self.store.save(actions, restoring=restore)
        for change in plan:
            if change.operation == _SKIP or (change.operation == _PRESERVE and not restore):
                continue
            target = self.targets[change.target]
            if target.read() != change.current:
                raise ValueError(f"{change.target} changed since preview")
            record = records[change.target]
            if change.current != change.wanted:
                self._record_write(actions, record, target, restore)
                target.write(change.wanted)
                if target.read() != change.wanted:
                    raise ValueError(f"{change.target} could not be verified")
            record["status"] = (
                (PRESERVED if change.operation == _PRESERVE else RESTORED) if restore else VERIFIED
            )
            self.store.save(actions, restoring=restore)
            self.say(f"{record['status'].capitalize()}: {change.target}")
        if restore and all(action["status"] in {RESTORED, PRESERVED} for action in actions):
            self.store.clear()

    def _record_write(
        self, actions: list[SetupRecord], record: SetupRecord, target: SetupTarget, restore: bool
    ) -> None:
        record["status"] = RESTORING if restore else PENDING
        if not restore and target.persistent_target is not None:
            if self.boot_id is None:
                record.pop("boot_id", None)
            else:
                record["boot_id"] = self.boot_id
        self.store.save(actions, restoring=restore)
