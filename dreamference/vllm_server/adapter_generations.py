"""Who owns an adapter library a start has finished, and which lock covers what.

Where the hub cannot be ragon-serve's library, every start fills a folder of its own, a generation:
`adapter-library/<token>` in the gate's state folder. One rule holds for all of them:

- **Every start with adapters holds a lease**, also one that has the hub as its library.
- **The start that made a generation owns it** until its engine's container exists: it holds the
  generation's lease, a lock the system frees when the process ends, however it ends. From then on
  the container owns it, by a label that names the token, until the container is removed.
- **Only `sweep` removes a finished generation**, and only one that no lease, no container and no
  gate's list names. Leases are asked before containers, so a start that hands over in between
  is seen by one of the two. When Docker does not answer, nothing is removed.
- **Every gate has a list of its own** (`adapter_lists.py`), which belongs to the start on its port
  that wrote it last. A start writes or withdraws it only once the engine of the port is gone, so a
  start that breaks off before that leaves the engine with its list. It may withdraw only that list,
  and only as it found it when it came or wrote it itself; that check and the removal are one step
  under the list's lock. What a start cut off in between leaves is on record beside the list
  (`adapter_intents.py`), and the next command on the port withdraws it if no engine runs there.
- **What cannot be read is not absent.** While one list, or which lists there are, is not known,
  nothing is removed. Nor is anything written, mounted or removed through a library folder that
  leads out of the gate's own.

A start holds its port first (`adapter_intents.py`). Then three locks, taken in this order and
never the other way round:

1. `adapter-library.lock` (all gates of this folder): the library's folder. Filling and sweeping.
2. `.locks/ragon-adapters.lock` in the hub (every gate of that hub): the names `lora.*` there. Only
   a name on record as made here (`library-links.json`) is ever changed or removed, and one that
   leads to an existing snapshot only while no gate's list names it, that of the start's own port
   included, and no other start holds a lease. A start that needs a taken name for something else
   takes a generation of its own; the next start after it finds the name free.
3. `adapters-<port>.json.lock` (one gate): its list, and the intent of the start on its port. Held
   for one read and one write, never for a copy or a question to Docker.

`engine.key.lock` (all gates of this folder) covers the first start's making of the engine's key and
nothing else; no other lock is taken under it.

Every wait for a lock ends. A start that does not get one serves the base model alone.
"""

import os
import shutil
import stat
import subprocess
import time
from collections.abc import Callable, Collection, Iterator
from contextlib import contextmanager, suppress
from pathlib import Path
from typing import IO, Final

from dreamference.config.file_lock import FileLock
from dreamference.link_or_copy import is_link
from dreamference.vllm_server.adapter_lists import TOKEN

LIBRARY_DIR: Final[str] = "adapter-library"
LEASES_DIR: Final[str] = "adapter-library.starts"
LIBRARY_LOCK: Final[str] = "adapter-library.lock"
HUB_LOCK: Final[tuple[str, str]] = (".locks", "ragon-adapters.lock")
CONTAINER_LABEL: Final[str] = "ragon.adapter-library"
LOCK_POLL_S: Final[float] = 0.1
DOCKER_WAIT_S: Final[float] = 10.0


class AdapterGenerations:
    """The locks, the leases and the removal of the libraries starts have made."""

    @classmethod
    @contextmanager
    def held(
        cls, path: Path, wait_s: float, waiting: Callable[[], None] | None = None
    ) -> Iterator[None]:
        """Holds a lock file; waits at most `wait_s` for it.

        Args:
            path: The lock file; it and its folder are made when missing.
            wait_s: How long another holder may keep it; 0 asks once.
            waiting: Called once when the lock is not free at once.

        Yields:
            None: While the lock is held.

        Raises:
            TimeoutError: It was not free in time.
            OSError: The file cannot be opened or locked.
        """
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("a+", encoding="utf-8") as handle:
            until = time.monotonic() + wait_s
            while not cls._taken(handle):
                if time.monotonic() >= until:
                    raise TimeoutError(f"{path} stayed locked")
                if waiting is not None:
                    waiting()
                    waiting = None
                time.sleep(LOCK_POLL_S)
            try:
                yield
            finally:
                FileLock.unlock(handle)

    @staticmethod
    def _taken(handle: IO[str]) -> bool:
        """Takes a lock if it is free; tells whether it did."""
        try:
            FileLock.lock(handle, wait=False)
        except BlockingIOError:
            return False
        return True

    @staticmethod
    def own_folder(gate_dir: Path, name: str) -> Path:
        """A folder of the gates' own, which must not lead anywhere else.

        Args:
            gate_dir: The gates' state folder, which is trusted, also when it is a link itself.
            name: The folder's name in it.

        Returns:
            Path: The folder; it need not exist yet.

        Raises:
            OSError: It is a link or a junction, or leads out of the state folder.
        """
        folder = gate_dir / name
        if is_link(folder) or folder.resolve() != gate_dir.resolve() / name:
            raise OSError(f"{folder} leads out of this gate's folder")
        return folder

    @staticmethod
    def missing(path: Path) -> bool:
        """Whether nothing is there; False also when that cannot be told."""
        try:
            path.stat()
        except FileNotFoundError:
            return True
        except OSError:
            return False
        return False

    @classmethod
    def lease(cls, gate_dir: Path, token: str) -> IO[str]:
        """Marks a generation, or the hub's names, as a start's while it keeps the answer open.

        Args:
            gate_dir: The gate's state folder.
            token: The generation's name; any new one for a start that has the hub as its library.

        Returns:
            IO[str]: The lease; `release` ends it, and so does the end of the process.

        Raises:
            OSError: The lease cannot be written, or another start has it.
        """
        path = cls.own_folder(gate_dir, LEASES_DIR) / token
        path.parent.mkdir(parents=True, exist_ok=True)
        handle = path.open("a+", encoding="utf-8")
        try:
            FileLock.lock(handle, wait=False)
        except BaseException:
            handle.close()
            raise
        return handle

    @staticmethod
    def release(lease: IO[str] | None) -> None:
        """Ends a start's lease: its container has the generation now, or it never will.

        Args:
            lease: `lease()`'s answer; None, or one that has ended, is left alone.
        """
        if lease is None or lease.closed:
            return
        with lease, suppress(OSError):
            FileLock.unlock(lease)
        with suppress(OSError):
            Path(lease.name).unlink()

    @classmethod
    def leased(cls, gate_dir: Path, token: str) -> bool:
        """Whether a start that still runs owns a generation; also when that cannot be told."""
        try:
            path = cls.own_folder(gate_dir, LEASES_DIR) / token
            with path.open("r+", encoding="utf-8") as handle:
                FileLock.lock(handle, wait=False)
                FileLock.unlock(handle)
        except FileNotFoundError:
            return False
        except OSError:
            return True
        return False

    @classmethod
    def starting(cls, gate_dir: Path) -> bool:
        """Whether a start that still runs holds a lease; also when that cannot be told.

        Args:
            gate_dir: The gate's state folder.

        Returns:
            bool: False only when every lease is known to have ended.
        """
        cls._drop_dead_leases(gate_dir)
        try:
            names = [path.name for path in cls.own_folder(gate_dir, LEASES_DIR).iterdir()]
        except FileNotFoundError:
            return False
        except OSError:
            return True
        return any(cls.leased(gate_dir, name) for name in names)

    @classmethod
    def in_containers(cls) -> set[str] | None:
        """The generations that containers mount, running or not.

        Returns:
            set[str] | None: Their tokens; None when Docker does not say.
        """
        command = ["docker", "ps", "-a", "--filter", f"label={CONTAINER_LABEL}"]
        command += ["--format", f'{{{{.Label "{CONTAINER_LABEL}"}}}}']
        try:
            listed = subprocess.run(
                command, capture_output=True, text=True, check=False, timeout=DOCKER_WAIT_S
            )
        except (OSError, subprocess.SubprocessError):
            return None
        return set(listed.stdout.split()) if listed.returncode == 0 else None

    @classmethod
    def mount(cls, gate_dir: Path, generation: Path, inside: str) -> list[str]:
        """The engine's mount of a generation, read-only, and the label that makes it the owner.

        Args:
            gate_dir: The gate's state folder.
            generation: The generation's folder.
            inside: Its name in the container.

        Returns:
            list[str]: The options of `docker run`.

        Raises:
            OSError: The folder is not a generation of this gate.
        """
        cls.check(gate_dir, generation)
        label = f"{CONTAINER_LABEL}={generation.name}"
        return ["--label", label, "-v", f"{generation}:{inside}:ro"]

    @classmethod
    def check(cls, gate_dir: Path, generation: Path) -> None:
        """Refuses a folder that is not a generation of this gate, wherever its name came from.

        Args:
            gate_dir: The gate's state folder.
            generation: The folder.

        Raises:
            OSError: Its name is no token, it is a link, it is not directly in the library, or it
                is not there.
        """
        root = cls.own_folder(gate_dir, LIBRARY_DIR)
        if (
            TOKEN.fullmatch(generation.name) is None
            or generation.parent != root
            or is_link(generation)
            or generation.resolve().parent != root.resolve()
        ):
            raise OSError(f"{generation} is not a library of this gate")
        if not stat.S_ISDIR(os.lstat(generation).st_mode):
            raise OSError(f"{generation} is not a folder")

    @classmethod
    def sweep(cls, gate_dir: Path, kept: Collection[object]) -> None:
        """Removes what no start and no container uses. Under the library's lock only.

        Args:
            gate_dir: The gate's state folder.
            kept: Generations that stay whatever else is known.

        Raises:
            OSError: The library's folder cannot be listed or leads elsewhere; nothing is removed.
        """
        root = cls.own_folder(gate_dir, LIBRARY_DIR)
        # In this order (the rule above): the folders, their leases, then the containers.
        unused = [
            folder
            for folder in root.iterdir()
            if folder not in kept and not cls.leased(gate_dir, folder.name)
        ]
        mounted = cls.in_containers() if unused else set()
        if mounted is None:
            return
        for folder in unused:
            if folder.name not in mounted:
                shutil.rmtree(folder, ignore_errors=True)
        cls._drop_dead_leases(gate_dir)

    @classmethod
    def _drop_dead_leases(cls, gate_dir: Path) -> None:
        """Removes the lease files that killed starts left for generations that are gone."""
        with suppress(OSError):
            for path in cls.own_folder(gate_dir, LEASES_DIR).iterdir():
                gone = cls.missing(gate_dir / LIBRARY_DIR / path.name)
                if gone and not cls.leased(gate_dir, path.name):
                    path.unlink()


__all__ = ["AdapterGenerations"]
