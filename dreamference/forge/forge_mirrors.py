"""Mirror nodes (specs/DREAMFERENCE_RAGON_FORGEJO.md §0.2, §2.1, §3.1).

Every node that is not the forge of record runs a read-only mirror: a Forgejo pull mirror of
each repository the forge of record holds that is not private, pulled every ten minutes with the
read token of the record's `mirror` account. A private repository is invisible to that account,
so it can never become a mirror.

Managing goes over the pairing, as every node operation does: the node `forge mirrors sync` runs
on asks the forge of record for the *plan* (its node id, its host name, the token and the
repositories; `forge-mirror-plan` over SSH, or locally on the record) and hands it to each paired
mirror node (`forge-mirror-apply`, the plan on standard input), which creates the pull mirrors it
lacks. The record's own timer does the same for the nodes it is paired with, so a repository
created on the record reaches the mirrors within the hour.
"""

import contextlib
import json
import sys
import time
from collections.abc import Iterator
from http import HTTPStatus
from typing import IO, Any, Final

from dreamference.config.file_lock import FileLock
from dreamference.forge.forge_accounts import ForgeAccounts
from dreamference.forge.forge_app_ini import RECORD_ALIAS
from dreamference.forge.forge_container import ForgeContainer
from dreamference.forge.forge_repositories import ForgeRepositories
from dreamference.forge.forge_settings import (
    HTTP_PORT,
    MIRROR_ACCOUNT,
    OWNER,
    ROLE_MIRROR,
    ROLE_RECORD,
    SETTLED_RECORD,
    ForgeSettings,
)
from dreamference.forge.forge_state_error import ForgeStateError

WORKING: Final[str] = "working"
ABSENT: Final[str] = "absent"
HALF_MADE: Final[str] = "half-made"
OTHER: Final[str] = "other"
DESCRIPTION: Final[str] = "Read-only mirror of "
# What the forge says of a pull that never happened: no mirror row behind the repository.
NEVER: Final[str] = "0001-01-01T00:00:00Z"
REMOVED: Final[str] = "its half-made copy was removed; the next apply makes the mirror"
# How long an apply waits for another one on this node before it refuses.
APPLY_WAIT_S: Final[float] = 60.0


class ForgeMirrors:
    """Builds, sends and applies the mirror plan."""

    @classmethod
    def plan(cls) -> dict[str, Any] | None:
        """Build, on the forge of record, the plan a mirror node needs.

        Returns:
            dict[str, Any] | None: `record_node`, `record_name`, `token` and `repositories`
            (`owner/name` of each repository that is not private), or None when this node is not
            the forge of record or its forge does not answer.
        """
        from dreamference.forge.forge_backup import ForgeBackup

        if ForgeSettings.role() != ROLE_RECORD or not ForgeContainer.running():
            return None
        token = ForgeAccounts.mirror_token()
        if token is None:
            return None
        try:
            repositories = ForgeRepositories.all()
        except RuntimeError:
            return None
        return {
            "record_node": ForgeBackup.node_id(),
            "record_name": ForgeBackup.host_name(),
            "token": token,
            "repositories": sorted(
                repo["full_name"]
                for repo in repositories
                if not ForgeRepositories.never_mirrored(repo)
            ),
        }

    @classmethod
    def serve_plan(cls) -> int:
        """Print the plan as JSON (the forced command's `forge-mirror-plan`).

        Returns:
            int: 0, or 1 when this node cannot give one.
        """
        plan = cls.plan()
        if plan is None:
            print("this node is not a running forge of record", file=sys.stderr)
            return 1
        print(json.dumps(plan))
        return 0

    @classmethod
    def apply(cls, plan: dict[str, Any]) -> list[str]:
        """Record the forge of record on a mirror node and create the pull mirrors it lacks.

        Args:
            plan: The record's plan.

        Returns:
            list[str]: One line per repository: mirrored now, already there, or why not.
        """
        from dreamference.forge.forge_backup import ForgeBackup

        if plan.get("record_node") == ForgeBackup.node_id():
            return ["this node is the forge of record"]
        try:
            with ForgeSettings.state_lock():
                state = ForgeSettings.decided_state()
                if state.get("role") == ROLE_RECORD:
                    return [cls._record_here(plan)]
                changed = state.get("record_node") != plan.get("record_node")
                ForgeSettings.update_state(
                    role=ROLE_MIRROR,
                    record_node=plan.get("record_node"),
                    record_name=plan.get("record_name"),
                    told_record=None,
                    **{SETTLED_RECORD: plan.get("record_node")},
                )
        except ForgeStateError as error:
            return [f"refused: {error}"]
        ForgeSettings.write_secret("record-mirror-token", str(plan.get("token", "")))
        if changed:
            # The container learns the record's address (`--add-host`) when it starts.
            from dreamference.forge.forge_service import ForgeService

            ForgeService.restart()
            ForgeContainer.wait_until_answering()
        admin = ForgeAccounts.admin_token()
        if not admin:
            return [
                "❌ this node's forge has no `forge-admin` token; run `ragon-admin forge on` on it"
            ]
        with cls._one_apply() as alone:
            if not alone:
                return ["refused: another apply of the mirror plan is running on this node"]
            return [cls._mirror(name, plan, admin) for name in plan.get("repositories", [])]

    @staticmethod
    def address(full_name: str) -> str:
        """Give the address a pull mirror of `full_name` pulls from: the record's, by its alias."""
        return f"http://{RECORD_ALIAS}:{HTTP_PORT}/{full_name}.git"

    @classmethod
    def kind(cls, status: int, repo: object, full_name: str) -> str:
        """Say what this forge holds under `full_name`: the one rule of what counts as mirrored.

        Mirrored is only what the forge shows as a pull mirror of the record's address with its
        pull schedule; a mirror of an empty repository is one too. Absent is only a 404. A copy
        this code began (the mirror flag, the record's address, its description) that is empty,
        of size 0, has no schedule and was never pulled is half-made: a migration that failed
        keeps it (#4604). Anything else, an unreadable answer included, is left and refused.

        Args:
            status: The forge's answer to `GET /repos/{full_name}`.
            repo: Its body.
            full_name: `owner/name`.

        Returns:
            str: WORKING, ABSENT, HALF_MADE or OTHER.
        """
        if status == HTTPStatus.NOT_FOUND:
            return ABSENT
        if status != HTTPStatus.OK or not isinstance(repo, dict):
            return OTHER
        if repo.get("mirror") is not True or repo.get("original_url") != cls.address(full_name):
            return OTHER
        if repo.get("mirror_interval"):
            return WORKING
        begun = str(repo.get("description") or "").startswith(DESCRIPTION)
        empty = repo.get("empty") is True and repo.get("size") == 0
        return HALF_MADE if begun and empty and repo.get("mirror_updated") == NEVER else OTHER

    @classmethod
    def working(cls, repo: dict[str, Any]) -> bool:
        """Tell whether a repository the forge listed is a working pull mirror of the record."""
        return cls.kind(HTTPStatus.OK, repo, str(repo.get("full_name"))) == WORKING

    @classmethod
    def _look(cls, full_name: str, admin: str) -> str:
        status, repo = ForgeContainer.api("GET", f"/repos/{full_name}", admin)
        return cls.kind(status, repo, full_name)

    @classmethod
    def _mirror(cls, full_name: str, plan: dict[str, Any], admin: str) -> str:
        """Make one repository a working pull mirror, or say why it is not one.

        Args:
            full_name: `owner/name`.
            plan: The record's plan.
            admin: This forge's `forge-admin` token.

        Returns:
            str: Its line: mirrored, mirror created, not mirrored or refused.
        """
        found, unanswered = cls._look(full_name, admin), cls._unanswered()
        if found in (WORKING, ABSENT) and full_name in unanswered:
            cls._write_unanswered(unanswered - {full_name})
        if found == WORKING:
            return f"{full_name}: mirrored"
        if found == HALF_MADE and full_name in unanswered:
            return (
                f"{full_name}: refused: its first pull gave no answer and may still be running; "
                "it is left as it is (remove it on this forge when it stays empty)"
            )
        if found == HALF_MADE:
            return f"{full_name}: not mirrored: {cls._remove(full_name, admin) or REMOVED}"
        if found != ABSENT:
            return (
                f"{full_name}: refused: this forge holds a repository by that name that is not a "
                "working mirror of the record; it is left as it is"
            )
        owner, name = full_name.split("/", 1)
        if owner != OWNER:
            ForgeRepositories.ensure_organisation(owner)
        body = {
            "clone_addr": cls.address(full_name),
            "repo_name": name,
            "repo_owner": owner,
            "mirror": True,
            "mirror_interval": "10m",
            "private": False,
            "auth_username": MIRROR_ACCOUNT,
            "auth_token": plan.get("token", ""),
            "service": "git",
            "description": f"{DESCRIPTION}{plan.get('record_name')}'s {full_name}",
        }
        status, answer = ForgeContainer.api("POST", "/repos/migrate", admin, body, timeout=1800)
        if status == HTTPStatus.CREATED:
            return f"{full_name}: mirror created"
        message = answer.get("message") if isinstance(answer, dict) else answer
        line = f"{full_name}: not mirrored (HTTP {status}: {message})"
        # A migration that answered keeps what it began; one that did not may still be running.
        if not status:
            cls._write_unanswered(cls._unanswered() | {full_name})
        elif cls._look(full_name, admin) == HALF_MADE:
            line += f"; {cls._remove(full_name, admin) or REMOVED}"
        return line

    @staticmethod
    def _unanswered() -> set[str]:
        """Name the repositories whose migration gave no answer: their pull may still run."""
        path = ForgeSettings.secrets_dir() / "mirrors-unanswered"
        return set(path.read_text().split()) if path.exists() else set()

    @staticmethod
    def _write_unanswered(names: set[str]) -> None:
        path = ForgeSettings.secrets_dir() / "mirrors-unanswered"
        path.write_text("".join(f"{name}\n" for name in sorted(names)))

    @staticmethod
    def _remove(full_name: str, admin: str) -> str:
        """Remove a half-made copy; say why not when the forge refuses ("" when it is gone)."""
        status, _ = ForgeContainer.api("DELETE", f"/repos/{full_name}", admin)
        if status == HTTPStatus.NO_CONTENT:
            return ""
        return f"its half-made copy could not be removed (HTTP {status})"

    @staticmethod
    @contextlib.contextmanager
    def _one_apply() -> Iterator[bool]:
        """Apply one plan at a time on this node: a migration under way looks half-made.

        Yields:
            bool: True holding the lock; False when another apply kept it for APPLY_WAIT_S.
        """
        folder = ForgeSettings.secrets_dir()
        folder.mkdir(parents=True, exist_ok=True)
        with (folder / "mirrors.lock").open("a") as handle:
            if not ForgeMirrors._take(handle):
                yield False
                return
            try:
                yield True
            finally:
                FileLock.unlock(handle)

    @staticmethod
    def _take(handle: IO[Any]) -> bool:
        """Take the apply lock within APPLY_WAIT_S; False when another apply keeps it."""
        deadline = time.monotonic() + APPLY_WAIT_S
        while True:
            try:
                FileLock.lock(handle, wait=False)
                return True
            except BlockingIOError:
                if time.monotonic() >= deadline:
                    return False
                time.sleep(1)

    @classmethod
    def _record_here(cls, plan: dict[str, Any]) -> str:
        """Say what a forge of record does with another record's plan."""
        from dreamference.forge.forge_service import ForgeService

        if ForgeService.holds_no_repository():
            return (
                "refused: this node holds a forge of record with no repository; "
                f"`ragon-admin forge on --record {plan.get('record_node')}` on it makes it a "
                f"mirror of {plan.get('record_name')}"
            )
        return (
            "refused: this node holds the forge of record; `forge move` hands the role over first"
        )

    @classmethod
    def serve_apply(cls, text: str) -> int:
        """Apply a plan read from standard input (the forced command's `forge-mirror-apply`).

        Args:
            text: The plan as JSON.

        Returns:
            int: 0 when every repository is mirrored, 1 otherwise, 2 when the plan is unreadable.
        """
        try:
            plan = json.loads(text)
        except ValueError:
            print("refused: not a mirror plan", file=sys.stderr)
            return 2
        if not isinstance(plan, dict) or not isinstance(plan.get("repositories"), list):
            print("refused: not a mirror plan", file=sys.stderr)
            return 2
        if not ForgeSettings.enabled():
            print("the forge is off on this node", file=sys.stderr)
            return 1
        lines = cls.apply(plan)
        print("\n".join(lines))
        return 0 if cls.took(lines) else 1

    @staticmethod
    def took(lines: list[str]) -> bool:
        """Tell whether `apply` mirrored every repository.

        Args:
            lines: What `apply` answered.

        Returns:
            bool: True when every line says the repository is mirrored.
        """
        return all(line.endswith(("mirrored", "mirror created")) for line in lines)

    @classmethod
    def fetch_plan(cls) -> dict[str, Any] | None:
        """Get the mirror plan, from this node or from the forge of record.

        Returns:
            dict[str, Any] | None: The plan, from this node when it is the record, else from
            the forge of record over the pairing (when this node is paired with it).
        """
        from dreamference.node.node_pairing import NodePairing

        if ForgeSettings.role() == ROLE_RECORD:
            return cls.plan()
        record_node = ForgeSettings.state().get("record_node")
        record = NodePairing.find(record_node) if record_node else None
        if record is None:
            return None
        result = NodePairing.run(record, "forge-mirror-plan")
        try:
            plan = json.loads(result.stdout) if result.returncode == 0 else None
        except ValueError:
            return None
        return plan if isinstance(plan, dict) else None

    @classmethod
    def sync(cls, quiet: bool = False) -> int:
        """Hand the plan to this node (when it is a mirror) and every paired node.

        This is `forge mirrors sync`, and the timer's run.

        Args:
            quiet: Print problems only (the timer's run).

        Returns:
            int: 0 when every node took it, 1 otherwise.
        """
        from dreamference.node.node_pairing import NodePairing

        plan = cls.fetch_plan()
        if plan is None:
            print(
                "❌ No mirror plan: this node is not the forge of record, and is not paired with it."
            )
            return 1
        code = 0
        if ForgeSettings.role() == ROLE_MIRROR:
            lines = cls.apply(plan)
            if not cls.took(lines):
                code = 1
            if not quiet or code:
                print("\n".join(f"   here: {line}" for line in lines))
        for record in NodePairing.paired():
            if record["node"] == plan["record_node"]:
                continue
            result = NodePairing.run(record, "forge-mirror-apply", input_text=json.dumps(plan))
            name = record.get("name") or record["node"]
            if result.returncode != 0:
                code = 1
                print(f"⚠️  {name}: {(result.stdout + result.stderr).strip()[-300:] or 'no answer'}")
            elif not quiet:
                print("\n".join(f"   {name}: {line}" for line in result.stdout.splitlines()))
        return code
