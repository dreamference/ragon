"""Admin mode fleet: node tags and one action run on a selection of nodes (row A25).

`fleet.tag.set` and `fleet.tag.remove` keep the admin's node groups in one private file on the
primary. `fleet.run` wraps one catalogue action marked for fleets and runs it on each selected node
in turn, as one job with one line per node (RQ-38.3). Each node's change lock is taken for that
node's step only (spec 5.2), so a node that is busy, failing or gone never hides the others'
results. The risk of `fleet.run` is the wrapped action's resolved risk (`inherit`), computed by
`catalogue.effective`; the checks that gate it (step-up, keys) run on that value before the job
starts, in the routes and the runner.

The wire is a `FleetTransport` the primary hands in; nothing here opens a connection.
"""

from __future__ import annotations

import contextlib
import json
import os
import threading
import time
from collections.abc import Callable, Iterator, Mapping, Sequence
from pathlib import Path
from typing import Any, Final

from dreamference.admin import catalogue
from dreamference.admin.catalogue import AdminRefusalError
from dreamference.admin.fleet_busy_error import FleetBusyError
from dreamference.admin.fleet_transport import FleetTransport
from dreamference.admin.jobs import AdminJobs

# English source of every sentence the page shows; the keys are what A3's table will take over.
TEXT: Final[dict[str, str]] = {
    "not_fleet": "`{action}` cannot run on a selection of nodes.",
    "no_nodes": "No node is selected.",
    "no_tag": "No node has the tag `{tag}`.",
    "unknown_node": "This fleet does not know that node.",
    "busy": "{holder} is running {running} on this node since {since}.",
    "node_failed": "The action failed on this node.",
    "node_done": "Done.",
    "run_done": "{done} of {total} nodes done.",
    "run_failed": "{done} of {total} nodes done, {failed} failed.",
    "stage": "{action} on {node} ({index} of {total})",
    "tag_set": "Tag `{tag}` set.",
    "tag_removed": "Tag `{tag}` removed.",
    "tag_absent": "The node has no tag `{tag}`.",
}

TAGS_FILE: Final[str] = "admin-fleet-tags.json"
FLEET_RUN: Final[str] = "fleet.run"
PRIVATE_MODE: Final[int] = 0o600
READ: Final[str] = "read"
WINDOWS_OS: Final[str] = "nt"
LOCK_RETRY_S: Final[float] = 0.005
_WINDOWS_LOCK: Final[threading.Lock] = threading.Lock()
JobFunction = Callable[..., Mapping[str, Any]]


class Fleet:
    """Tags and fleet runs."""

    # ---- tags -------------------------------------------------------------------------------

    @classmethod
    def tags_path(cls) -> Path:
        """The file holding the tags, computed per call so tests get their own home."""
        return AdminJobs.state_dir() / TAGS_FILE

    @staticmethod
    def _acquire_windows_lock(descriptor: int) -> None:
        import msvcrt

        while True:
            os.lseek(descriptor, 0, os.SEEK_SET)
            try:
                msvcrt.locking(descriptor, msvcrt.LK_NBLCK, 1)  # type: ignore[attr-defined]
            except OSError:
                time.sleep(LOCK_RETRY_S)
            else:
                return

    @staticmethod
    def _release_windows_lock(descriptor: int) -> None:
        import msvcrt

        os.lseek(descriptor, 0, os.SEEK_SET)
        with contextlib.suppress(OSError):
            msvcrt.locking(descriptor, msvcrt.LK_UNLCK, 1)  # type: ignore[attr-defined]

    @classmethod
    @contextlib.contextmanager
    def _windows_locked(cls, descriptor: int) -> Iterator[None]:
        with _WINDOWS_LOCK:
            cls._acquire_windows_lock(descriptor)
            try:
                yield
            finally:
                cls._release_windows_lock(descriptor)

    @classmethod
    @contextlib.contextmanager
    def _locked(cls) -> Iterator[None]:
        path = cls.tags_path()
        AdminJobs.private_dir(path.parent)
        descriptor = AdminJobs.private_open(path.with_suffix(".lock"), os.O_RDWR | os.O_CREAT)
        try:
            if os.name == WINDOWS_OS:
                with cls._windows_locked(descriptor):
                    yield
            else:
                import fcntl  # POSIX only; imported here so the module also loads on Windows

                fcntl.flock(descriptor, fcntl.LOCK_EX)
                yield
        finally:
            os.close(descriptor)

    @classmethod
    def tags(cls) -> dict[str, list[str]]:
        """Returns: dict[str, list[str]]: Each node id with its sorted tags; unreadable means none."""
        try:
            data = json.loads(cls.tags_path().read_text())
        except (OSError, ValueError):
            return {}
        if not isinstance(data, dict):
            return {}
        return {
            str(node): sorted({tag for tag in tags if isinstance(tag, str)})
            for node, tags in data.items()
            if isinstance(tags, list)
        }

    @classmethod
    def _save(cls, tags: Mapping[str, Sequence[str]]) -> None:
        path = cls.tags_path()
        staging = path.with_name(f".{path.name}.{os.getpid()}.tmp")
        flags = os.O_WRONLY | os.O_CREAT | os.O_TRUNC
        with os.fdopen(AdminJobs.private_open(staging, flags), "w") as handle:
            handle.write(json.dumps({n: list(t) for n, t in sorted(tags.items()) if t}, indent=2))
        staging.chmod(PRIVATE_MODE)
        staging.replace(path)

    @classmethod
    def tag_set(cls, node: str, tag: str, known: Sequence[str] | None = None) -> dict[str, Any]:
        """Gives a node a tag (RQ-38.2); setting a tag it has is not an error.

        Args:
            node: The node's id.
            tag: The tag, a catalogue `name`.
            known: The node ids of the fleet; a node outside it is refused when given.

        Returns:
            dict[str, Any]: `{"ok", "summary", "tags"}`, the node's tags after the change.
        """
        if known is not None and node not in known:
            return cls._answer(False, TEXT["unknown_node"], [])
        with cls._locked():
            tags = cls.tags()
            tags[node] = sorted({*tags.get(node, []), tag})
            cls._save(tags)
        return cls._answer(True, TEXT["tag_set"].format(tag=tag), tags[node])

    @classmethod
    def tag_remove(cls, node: str, tag: str) -> dict[str, Any]:
        """Takes a tag off a node.

        Args:
            node: The node's id.
            tag: The tag.

        Returns:
            dict[str, Any]: `{"ok", "summary", "tags"}`; not ok when the node had no such tag.
        """
        with cls._locked():
            tags = cls.tags()
            held = tags.get(node, [])
            if tag not in held:
                return cls._answer(False, TEXT["tag_absent"].format(tag=tag), held)
            tags[node] = [item for item in held if item != tag]
            cls._save(tags)
        return cls._answer(True, TEXT["tag_removed"].format(tag=tag), tags[node])

    @classmethod
    def forget_node(cls, node: str) -> None:
        """Drops a removed node's tags so a later node with the same id starts clean."""
        with cls._locked():
            tags = cls.tags()
            if tags.pop(node, None) is not None:
                cls._save(tags)

    @staticmethod
    def _answer(ok: bool, summary: str, tags: Sequence[str]) -> dict[str, Any]:
        return {"ok": ok, "summary": summary, "tags": list(tags)}

    # ---- the run ----------------------------------------------------------------------------

    @classmethod
    def resolved(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """The resolved risk of a `fleet.run` request: that of the wrapped action (`inherit`).

        Args:
            inputs: The checked `fleet.run` inputs.

        Returns:
            dict[str, Any]: `{"risk", "root", "long", "network", "cuts"}`.
        """
        return catalogue.effective(FLEET_RUN, inputs)

    @classmethod
    def targets(cls, inputs: Mapping[str, Any]) -> list[str]:
        """The nodes a request selects: the listed ones, or those carrying the tag.

        Args:
            inputs: The `fleet.run` inputs (the catalogue allows exactly one of `tag`, `nodes`).

        Returns:
            list[str]: Distinct node ids in a stable order.
        """
        if inputs.get("nodes"):
            chosen = list(inputs["nodes"])
        else:
            chosen = sorted(node for node, held in cls.tags().items() if inputs.get("tag") in held)
        return list(dict.fromkeys(chosen))

    @classmethod
    def vet(cls, inputs: Mapping[str, Any], lists: Mapping[str, Any] | None = None) -> list[str]:
        """Checks a `fleet.run` request and names its nodes, before any job starts.

        Args:
            inputs: The `fleet.run` inputs.
            lists: The picker lists (`node.list`) for the checks.

        Returns:
            list[str]: The nodes the run will visit.

        Raises:
            AdminRefusalError: The request, the wrapped action or its inputs are refused, the
                wrapped action is not marked for fleets, or no node is selected.
        """
        section = catalogue.load_catalogue()
        catalogue.vet_action_inputs(FLEET_RUN, dict(inputs), dict(lists or {}), section)
        action = inputs["action"]
        if action == FLEET_RUN or not section["actions"][action].get("fleet"):
            raise AdminRefusalError(TEXT["not_fleet"].format(action=action))
        nodes = cls.targets(inputs)
        if not nodes:
            raise AdminRefusalError(
                TEXT["no_tag"].format(tag=inputs["tag"]) if inputs.get("tag") else TEXT["no_nodes"]
            )
        return nodes

    @classmethod
    def step(
        cls, transport: FleetTransport, node: str, action: str, inputs: Mapping[str, Any]
    ) -> dict[str, Any]:
        """Runs the action on one node under its change lock; every failure ends as this node's line.

        Args:
            transport: The primary's wire.
            node: The node's id.
            action: The wrapped action.
            inputs: Its inputs.

        Returns:
            dict[str, Any]: `{"node", "ok", "summary"}`, plus `busy` when the lock was held.
        """
        changes = catalogue.effective(action, inputs)["risk"] != READ
        try:
            with transport.lock(node, action) if changes else contextlib.nullcontext():
                answer = dict(transport.run(node, action, inputs))
        except FleetBusyError as error:
            summary = TEXT["busy"].format(
                holder=error.holder, running=error.running, since=error.since
            )
            return {"node": node, "ok": False, "summary": summary, "busy": True}
        except Exception as error:  # noqa: BLE001 - one node's failure must not stop the others
            return {
                "node": node,
                "ok": False,
                "summary": f"{TEXT['node_failed']} ({type(error).__name__})",
            }
        ok = bool(answer.get("ok", False))
        summary = str(answer.get("summary") or TEXT["node_done" if ok else "node_failed"])
        return {"node": node, "ok": ok, "summary": summary}

    @classmethod
    def run(
        cls,
        inputs: Mapping[str, Any],
        transport: FleetTransport,
        *,
        lists: Mapping[str, Any] | None = None,
        progress: Callable[[int | None, str], None] | None = None,
        log: Callable[[str], None] | None = None,
    ) -> dict[str, Any]:
        """Runs the wrapped action on every selected node, one after the other.

        Args:
            inputs: The `fleet.run` inputs.
            transport: The primary's wire.
            lists: The picker lists for the checks.
            progress: The job's progress hook.
            log: The job's log hook; gets one line per node.

        Returns:
            dict[str, Any]: `{"ok", "summary", "nodes"}`; `nodes` has one entry per node, in order,
            and `ok` is true only when every node is. A refusal returns `ok` false and no nodes.
        """
        try:
            nodes = cls.vet(inputs, lists)
        except AdminRefusalError as error:
            return {"ok": False, "summary": str(error), "nodes": []}
        action, wrapped = inputs["action"], dict(inputs.get("inputs", {}))
        lines: list[dict[str, Any]] = []
        for index, node in enumerate(nodes, start=1):
            if progress is not None:
                stage = TEXT["stage"].format(
                    action=action, node=node, index=index, total=len(nodes)
                )
                progress(100 * (index - 1) // len(nodes), stage)
            line = cls.step(transport, node, action, wrapped)
            lines.append(line)
            if log is not None:
                log(f"{node}: {'ok' if line['ok'] else 'failed'}: {line['summary']}")
        done = sum(1 for line in lines if line["ok"])
        failed = len(lines) - done
        key = "run_done" if not failed else "run_failed"
        summary = TEXT[key].format(done=done, total=len(lines), failed=failed)
        return {"ok": not failed, "summary": summary, "nodes": lines}

    @classmethod
    def job(cls, transport: FleetTransport, lists: Mapping[str, Any] | None = None) -> JobFunction:
        """The function `AdminJobs.execute` runs for a `fleet.run` job.

        Args:
            transport: The primary's wire.
            lists: The picker lists for the checks.

        Returns:
            JobFunction: `function(inputs, progress=..., log=...)`.
        """

        def function(
            inputs: Mapping[str, Any],
            progress: Callable[[int | None, str], None] | None = None,
            log: Callable[[str], None] | None = None,
        ) -> Mapping[str, Any]:
            return cls.run(inputs, transport, lists=lists, progress=progress, log=log)

        return function
