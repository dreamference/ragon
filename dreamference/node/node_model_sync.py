"""Copying a model's files to another node (specs/DREAMFERENCE_RAGON_NODE.md §12.2).

`ragon-admin node sync-model <node> <model>`.

A second Spark that is to serve the model this one already has need not download tens of gigabytes
again: the Hugging Face cache folders of the model and of its drafter are sent over the pairing as
one tar stream, each at the commit the model registry pins (its snapshot and the blobs that snapshot
links to; another revision in the sender's cache stays behind), which over the QSFP link
(`--address`) runs at the link's speed. The receiving node decides everything that lands on its
disk: only the cache folders of a key of its own model matrix are accepted, nothing may point
outside them, every content-addressed weight file is checked against its name, and files it already
has are kept. It writes into a staging folder and moves files into place only once all of them
checked out, so an interrupted copy leaves nothing half-written in the cache.
"""

import contextlib
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import time
from collections.abc import Iterator
from pathlib import Path, PurePosixPath
from typing import IO, Any, Final

from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.config.file_lock import FileLock
from dreamference.link_or_copy import link_or_copy

SYNC_PROTOCOL: Final[bytes] = b"RAGON-MODEL-SYNC 2"
REFUSED: Final[int] = 2
GIT_HASH_LENGTH: Final[int] = 40
FORCED_COMMAND_REFUSAL: Final[int] = 2
GIB: Final[int] = 1024**3

# Free space a copy leaves on the receiving disk.
DISK_MARGIN: Final[int] = 10 * GIB

# A large file in the hub cache is stored under the SHA-256 of its content.
LFS_BLOB: Final[re.Pattern] = re.compile(r"[0-9a-f]{64}")
GIT_BLOB: Final[re.Pattern] = re.compile(r"[0-9a-f]{40}")

# The parts of a hub cache folder a copy may carry links in, and the parent a link may climb to.
BLOBS: Final[str] = "blobs"
SNAPSHOTS: Final[str] = "snapshots"
_SNAPSHOT_FILE_MIN_DEPTH: Final[int] = 4  # Model folder, snapshots, revision, file.
PARENT: Final[str] = ".."
_SLASH: Final[str] = "/"
_BACKSLASH: Final[str] = "\\"
_WINDOWS_PATH: Final[re.Pattern] = re.compile(r"[\\:]")  # one name in a tar, a path on Windows


def _say(text: str) -> None:
    """Writes one line for the person running the copy, and shows it at once."""
    sys.stdout.write(text + "\n")
    sys.stdout.flush()


def _warn(text: str) -> None:
    """Writes one line to standard error, where the node's side of the copy reports."""
    sys.stderr.write(text + "\n")


# The folder `receive` stages into, named for its process.
STAGING_NAME: Final[re.Pattern] = re.compile(r"\.ragon-sync-[0-9]+")
STAGING_GUARD: Final[str] = "model-receive.lock"


class NodeModelSync:
    """Both ends of a model copy."""

    @classmethod
    def repos(cls, model_key: str) -> list[str]:
        """Args: model_key: A key of the model matrix.

        Returns:
            List[str]: The Hugging Face repositories the model is served from: the checkpoint,
            the drafter its recipe names, if any, and the assets of every engine it can be served with
            (get_engine_assets), without duplicates: a node may be started with any of them.
        """
        from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry

        repos: list[str | None] = [
            ModelMatrixRegistry.resolve_hf_repo(model_key),
            ModelMatrixRegistry.get_speculative_draft_repo(model_key),
        ]
        engines: list[str | None] = [*ModelMatrixRegistry.engines(model_key)] or [None]
        for engine in engines:
            repos += [
                asset["repo"] for asset in ModelMatrixRegistry.get_engine_assets(model_key, engine)
            ]
        return [repo for repo in dict.fromkeys(repos) if repo and _SLASH in repo]

    @classmethod
    def folder_name(cls, repo: str) -> str:
        """Args: repo: A Hugging Face repository id.

        Returns:
            str: Its folder in the hub cache, `models--<owner>--<name>`.
        """
        return "models--" + repo.replace("/", "--")

    @classmethod
    def hub(cls) -> Path:
        """Return this machine's Hugging Face hub cache.

        Returns:
        Path: This machine's Hugging Face hub cache.
        """
        from dreamference.hardware.model_downloader import ModelDownloader

        return ModelDownloader.get_hf_cache_dir()

    @classmethod
    def members(cls, hub: Path, repo: str) -> list[Path] | None:
        """The paths of the hub cache that carry a repository at the commit the registry pins.

        Args:
            hub: The hub cache.
            repo: A Hugging Face repository id.

        Returns:
            list[Path] | None: For a pinned repository, its snapshot of that commit and the
            blobs the snapshot links to; for one no recipe pins, its whole cache folder. None when
            what would be sent is not here (for a pinned one, a cache holding only another
            revision, which is not the checkpoint the recipe was measured on).
        """
        from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry

        folder = hub / cls.folder_name(repo)
        pin = ModelMatrixRegistry.pinned_revision(repo)
        if not pin:
            return [folder] if (folder / "snapshots").is_dir() else None
        snapshot = folder / "snapshots" / pin
        if not snapshot.is_dir():
            return None
        blobs_dir = (folder / "blobs").resolve()
        blobs = set()
        for link in snapshot.rglob("*"):
            if link.is_symlink():
                target = link.resolve()
                if target.parent == blobs_dir:
                    blobs.add(folder / "blobs" / target.name)
        return [snapshot, *sorted(blobs)]

    @classmethod
    def size(cls, paths: list[Path]) -> int:
        """Args: paths: Cache folders, or files and folders in them.

        Returns:
            int: Bytes of the regular files in them that would be sent (links are free, and an
            unfinished download is not sent).
        """
        return sum(path.stat().st_size for path in cls._regular_files(paths))

    @staticmethod
    def _regular_files(paths: list[Path]) -> Iterator[Path]:
        """Walk the same regular cache members used to size the archive."""
        for root in paths:
            for path in root.rglob("*") if root.is_dir() else [root]:
                if (
                    not path.is_symlink()
                    and path.is_file()
                    and not path.name.endswith(".incomplete")
                ):
                    yield path

    @classmethod
    def _held_files(cls, paths: list[Path], hub: Path, have: dict[str, int]) -> dict[str, str]:
        """Match local payloads to the receiver's hash and size, including plain snapshot assets."""
        sizes = set(have.values())
        held = {}
        for path in paths:
            size = path.stat().st_size
            member = path.relative_to(hub)
            member_name = member.as_posix()
            parts = member.parts
            if size not in sizes:
                continue
            if member.parent.name == BLOBS and have.get(path.name) == size:
                if cls._file_digest(path, git_blob=len(path.name) == GIT_HASH_LENGTH) == path.name:
                    held[member_name] = path.name
            elif parts[1] == SNAPSHOTS:
                digest = cls._sha256(path)
                if have.get(digest) == size:
                    held[member_name] = digest
        return held

    @staticmethod
    def _send_remaining(
        command: list[str], paths: list[Path], hub: Path, held: dict[str, str]
    ) -> tuple[int, int]:
        """Stream the payloads the receiver lacks and the full snapshot layout.

        Python writes the archive on every system: the system's `tar` sends the second name of a
        file as a hard link, which every receiver refuses, and only GNU's can be told not to.
        """
        with subprocess.Popen(command, stdin=subprocess.PIPE) as ssh:
            assert ssh.stdin is not None
            try:
                with (
                    ssh.stdin,
                    tarfile.open(fileobj=ssh.stdin, mode="w|", bufsize=1024 * 1024) as archive,
                ):
                    NodeModelSync._write_remaining(archive, paths, hub, held)
            except (OSError, tarfile.TarError) as error:
                _warn(f"The remaining files could not be sent: {error}")
                return ssh.wait(), 1
            return ssh.wait(), 0

    @staticmethod
    def _write_remaining(
        archive: tarfile.TarFile, paths: list[Path], hub: Path, held: dict[str, str]
    ) -> None:
        """Write regular payloads independently even if their source inodes are shared."""
        for root in paths:
            for path in [root, *root.rglob("*")] if root.is_dir() else [root]:
                member = path.relative_to(hub)
                member_name = member.as_posix()
                if member.name.endswith(".incomplete"):
                    continue
                digest = held.get(member_name)
                if not digest and path.is_symlink():
                    info = tarfile.TarInfo(member_name)
                    info.type = tarfile.SYMTYPE
                    info.linkname = str(path.readlink()).replace(_BACKSLASH, _SLASH)
                    archive.addfile(info)
                elif not digest:
                    archive.dereference = True
                    archive.add(path, arcname=member_name, recursive=False)
                elif member.parts[1] == SNAPSHOTS:
                    # Reuse a plain snapshot file via the cache link the receiver already understands.
                    info = tarfile.TarInfo(member_name)
                    info.type = tarfile.SYMTYPE
                    info.linkname = "../" * (len(member.parts) - 2) + f"blobs/{digest}"
                    archive.addfile(info)

    @staticmethod
    def _inventory(record: dict[str, Any], model_key: str) -> dict[str, int]:
        """Ask the paired receiver for its content hashes. Older nodes refuse the word."""
        from dreamference.node.node_pairing import NodePairing

        probe = NodePairing.run(record, f"model-have {model_key}")
        if probe.returncode == FORCED_COMMAND_REFUSAL:
            return {}
        if probe.returncode:
            raise ValueError(
                f"Could not check the model files on {record['name']}: {probe.stderr.strip()}"
            )
        reply = json.loads(probe.stdout)
        have = reply.get("have") if isinstance(reply, dict) else None
        if not isinstance(have, dict) or not all(
            re.fullmatch(r"(?:[a-f0-9]{40}|[a-f0-9]{64})", key) and type(size) is int and size >= 0
            for key, size in have.items()
        ):
            raise ValueError("Invalid model-have response")
        return have

    # -- the sender ------------------------------------------------------------------------------

    @classmethod
    def sync(cls, name: str, model_key: str, address: str | None = None) -> int:
        """Sends a model's cache folders to a paired node.

        Args:
            name: The paired node.
            model_key: A key of the model matrix.
            address: Reach the node at this address instead of the advertised one (its QSFP
                link's). The host key is pinned to the node, so any address of it is checked.

        Returns:
            int: 0 when the node has the files, 1 otherwise.
        """
        from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry
        from dreamference.node.node_pairing import NodePairing

        if model_key not in ModelMatrixRegistry.MATRIX:
            _say(f"❌ {model_key} is not a key of the model matrix (`ragon-admin model list`).")
            return 1
        record: dict[str, Any] | None = NodePairing.find(name)
        if record is None:
            _say(f"❌ {name} is not a paired node. Pair once with: ragon-admin node add {name}")
            return 1
        if address:
            # An address given by hand is used as it is; otherwise every connection resolves the
            # node on the network first (NodePairing.resolve).
            record = dict(record, address=address, address_fixed=True)
        hub = cls.hub()
        resumed = cls._native_sync(record, model_key, hub)
        if resumed is not None:
            return resumed
        return cls._legacy_sync(record, model_key, hub)

    @classmethod
    def _legacy_sync(cls, record: dict[str, Any], model_key: str, hub: Path) -> int:
        """Stream a cache tar to a node that takes the original model-receive operation."""
        from dreamference.node.node_pairing import NodePairing

        repos = cls.repos(model_key)
        found = {repo: cls.members(hub, repo) for repo in repos}
        missing = [cls._described(repo) for repo, paths in found.items() if paths is None]
        if missing:
            _say(
                f"❌ This machine does not have {', '.join(missing)}: `ragon-admin model download {model_key}` "
                f"here first, or on {record['name']}."
            )
            return 1
        paths = [path for repo in repos for path in found[repo] or []]
        try:
            have = cls._inventory(record, model_key)
            files = list(cls._regular_files(paths))
            held = cls._held_files(files, hub, have) if have else {}
            kept = sum(have[digest] for digest in held.values())
            size = sum(path.stat().st_size for path in files) - kept
            command = NodePairing.ssh_command(record, f"model-receive {model_key} {size}")
        except (ValueError, LookupError, OSError) as error:
            _say(f"❌ {error}")
            return 1
        if held:
            _say(
                f"resuming: {len(held)} of {len(files)} files ({kept / GIB:.1f} GiB) already on {record['name']}"
            )
        _say(
            f"📤 Copying {model_key} ({size / GIB:.1f} GiB, {len(repos)} folder(s)) to {record['name']} "
            f"at {command[-2].partition('@')[2]}..."
        )
        started = time.time()
        code, tar_code = cls._send_remaining(command, paths, hub, held)
        if code != 0 or tar_code != 0:
            _say(
                f"❌ The copy did not complete (node exit {code}, tar exit {tar_code}); "
                f"{record['name']}'s cache is as it was."
            )
            return 1
        seconds = max(1.0, time.time() - started)
        _say(
            f"✅ {record['name']} has {model_key} ({size / GIB / seconds * 8:.1f} Gbit/s over {seconds:.0f} s). "
            f"Serve it there with: ragon-admin node set {record['name']} --model {model_key}"
        )
        return 0

    @classmethod
    def _native_sync(cls, record: dict[str, Any], key: str, hub: Path) -> int | None:
        """Use the verified-file protocol when both ends carry it."""
        from dreamference.node.node_pairing import NodePairing
        from dreamference.runner.codex_installer import CodexInstaller

        binary = CodexInstaller.get_codex_executable()
        if not binary:
            return None
        try:
            if not cls._supports_native(binary, key):
                return None
            probe = subprocess.run(
                NodePairing.ssh_command(record, f"model-sync-version {key}"),
                stdin=subprocess.DEVNULL,
                capture_output=True,
                timeout=30,
                check=False,
            )
            if probe.returncode == REFUSED:
                return None
            if probe.returncode or probe.stdout.strip() != SYNC_PROTOCOL:
                raise ValueError("the paired node did not confirm the model transfer protocol")
            command = NodePairing.ssh_command(record, f"model-sync-v2 {key}")
            with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as peer:
                assert peer.stdin is not None and peer.stdout is not None
                try:
                    sent = subprocess.run(
                        [binary, "node", "model-upload", key, str(hub)],
                        stdin=peer.stdout,
                        stdout=peer.stdin,
                        check=False,
                    )
                finally:
                    peer.stdin.close()
                reply = peer.stdout.readline(4096)
                if sent.returncode or peer.wait():
                    raise ValueError("the transfer stopped before adoption")
                acknowledgement = json.loads(reply)
                if (
                    not isinstance(acknowledgement, dict)
                    or acknowledgement.get("adopted") is not True
                ):
                    raise ValueError("the paired node did not adopt the model")
        except (OSError, ValueError, LookupError, subprocess.TimeoutExpired) as error:
            _warn(f"Model sync failed: {error}")
            return 1
        _say(f"✅ {record['name']} has {key}. {json.dumps(acknowledgement.get('transfer', {}))}")
        return 0

    @staticmethod
    def _supports_native(binary: str, key: str) -> bool:
        """Check the installed launcher's own registry and wire protocol."""
        try:
            result = subprocess.run(
                [binary, "node", "model-sync-version", key],
                stdin=subprocess.DEVNULL,
                capture_output=True,
                timeout=15,
                check=False,
            )
        except (OSError, subprocess.TimeoutExpired):
            return False  # no native receiver here: the caller takes the older transfer
        return result.returncode == 0 and result.stdout.strip() == SYNC_PROTOCOL

    @classmethod
    def native_receive(cls, key: str, probe: bool) -> int:
        """Serve the portable resumable receiver through a paired Linux command."""
        from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry
        from dreamference.runner.codex_installer import CodexInstaller

        binary = CodexInstaller.get_codex_executable()
        if (
            not binary
            or key not in ModelMatrixRegistry.MATRIX
            or not cls._supports_native(binary, key)
        ):
            return 2
        if probe:
            _say(SYNC_PROTOCOL.decode("ascii"))
            return 0
        return subprocess.run(
            [binary, "node", "model-download", key, str(cls.hub())], check=False
        ).returncode

    @classmethod
    def _described(cls, repo: str) -> str:
        """Names a repository's cache folder, at its pinned commit if it has one."""
        from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry

        pin = ModelMatrixRegistry.pinned_revision(repo)
        return f"{cls.folder_name(repo)} at {pin[:12]}" if pin else cls.folder_name(repo)

    # -- the node --------------------------------------------------------------------------------

    @classmethod
    def receive(cls, model_key: str, size: int) -> int:
        """Receives a model's cache folders on standard input, as a tar stream from `sync`.

        Args:
            model_key: The model being sent: a key of this node's own matrix, which decides the
                folders that may arrive.
            size: The bytes the sender will send, for the disk check.

        Returns:
            int: 0 when every file is in place; 1 when the copy failed; 2 when it was refused.
        """
        from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry
        from dreamference.node.node_serve import MODEL_KEY

        if not MODEL_KEY.fullmatch(model_key) or model_key not in ModelMatrixRegistry.MATRIX:
            _warn(f"❌ {model_key!r} is not a model this node knows.")
            return 2
        hub = cls.hub()
        hub.mkdir(parents=True, exist_ok=True)
        cls._sweep_staging(hub)
        free = shutil.disk_usage(hub).free
        if free < size + DISK_MARGIN:
            _warn(
                f"❌ This node has {free / GIB:.0f} GiB free; the copy needs "
                f"{(size + DISK_MARGIN) / GIB:.0f} with the margin."
            )
            return 2
        allowed = {cls.folder_name(repo) for repo in cls.repos(model_key)}
        staging = hub / f".ragon-sync-{os.getpid()}"
        held = cls._open_staging(staging)
        try:
            problem = cls._unpack(sys.stdin.buffer, staging, allowed, size)
            problem = problem or cls._verify(staging)
            if problem:
                _warn(f"❌ {problem}; nothing was added to the cache.")
                return 1
            added, kept = cls._merge(staging, hub)
        finally:
            shutil.rmtree(staging, ignore_errors=True)
            with cls._staging_guard():
                held.close()
                with contextlib.suppress(OSError):
                    (hub / f"{staging.name}.lock").unlink()
        _say(json.dumps({"model": model_key, "added": added, "already_here": kept}))
        return 0

    @classmethod
    @contextlib.contextmanager
    def _staging_guard(cls) -> Iterator[None]:
        """The one lock under which staging folders and their lock files are made and removed.

        Its file is never removed, so every process locks the same one.
        """
        # Beside the settings, not in the cache: a receive leaves nothing of its own there.
        path = ConfigPathResolver.user_path().parent / STAGING_GUARD
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("a") as guard:
            FileLock.lock(guard)
            yield

    @classmethod
    def _open_staging(cls, staging: Path) -> IO[str]:
        """Makes this receive's empty staging folder; returns its lock, held until the end.

        The system drops the lock when the process dies, which is how a sweep knows.
        """
        with cls._staging_guard():
            held = staging.with_name(f"{staging.name}.lock").open("a")
            FileLock.lock(held)
            shutil.rmtree(staging, ignore_errors=True)
            staging.mkdir()
        return held

    @classmethod
    def _sweep_staging(cls, hub: Path) -> None:
        """Removes the staging folders no running receive holds: a kill or power loss left them."""
        with cls._staging_guard():
            for staging in hub.glob(".ragon-sync-*"):
                named = STAGING_NAME.fullmatch(staging.name)
                if not named or staging.is_symlink() or not staging.is_dir():
                    continue
                # A folder or lock that cannot be read is left alone; the receive goes on.
                with contextlib.suppress(OSError):
                    cls._sweep_one(staging)

    @classmethod
    def _sweep_one(cls, staging: Path) -> None:
        """Removes one staging folder and its lock file, unless its receive still runs."""
        lock = staging.with_name(f"{staging.name}.lock")
        # A receive of an earlier version holds no lock: only the pid in the name tells.
        if not lock.exists() and cls._runs(int(staging.name.rsplit("-", 1)[1])):
            return
        with lock.open("a") as handle:
            try:
                FileLock.lock(handle, wait=False)
            except BlockingIOError:
                return
            shutil.rmtree(staging, ignore_errors=True)
            with contextlib.suppress(OSError):
                lock.unlink()

    @staticmethod
    def _runs(pid: int) -> bool:
        """Whether a process has this id (signal 0 touches nothing).

        Windows has no such question: signal 0 is a console event there, so the answer is yes.
        """
        if sys.platform.startswith("win"):
            return True
        try:
            os.kill(pid, 0)
        except (ProcessLookupError, OverflowError):
            return False
        except PermissionError:
            return True
        return True

    @classmethod
    def _unpack(cls, stream: IO[bytes], staging: Path, allowed: set, size: int) -> str | None:
        """Extracts the stream into `staging`; returns what was wrong with it, if anything.

        `size` is what the sender declared, counted as `size()` counts it: the free-space check was
        made for that much, so a copy that carries more is refused before it can fill the disk.
        """
        root = Path(staging).resolve()
        try:
            with tarfile.open(fileobj=stream, mode="r|") as archive:
                return cls._extract_all(archive, staging, root, allowed, size)
        except (tarfile.TarError, OSError) as error:
            return f"the copy was cut short or malformed ({error})"

    @classmethod
    def _extract_all(
        cls, archive: tarfile.TarFile, staging: Path, root: Path, allowed: set, size: int
    ) -> str | None:
        """Extracts each member that passes `_refusal`; returns the first refusal, if any.

        The links are made last: where an account may make none, the file itself gets the second
        name, and in the stream a snapshot comes before its blobs.
        """
        carried = 0
        links = []
        for member in archive:
            carried += member.size if member.isreg() else 0
            refusal = cls._refusal(member, carried, size, root, allowed)
            if refusal:
                return refusal
            if member.issym():
                links.append(tarfile.data_filter(member, str(staging)))
            else:
                # `data` also refuses devices and odd modes.
                archive.extract(member, staging, filter="data")
        for member in links:
            link = staging.joinpath(*PurePosixPath(member.name).parts)
            link.parent.mkdir(parents=True, exist_ok=True)
            link_or_copy(link, Path(member.linkname))
        return None

    @classmethod
    def _refusal(
        cls, member: tarfile.TarInfo, carried: int, size: int, root: Path, allowed: set
    ) -> str | None:
        """Says why a member of a copy is refused, or None when it may be extracted."""
        if carried > size:
            return f"the copy carried more than the {size} bytes it declared"
        if cls._stays_in_folder(member, root, allowed):
            return None
        return f"the copy carried {member.name}, which is not a folder of this model"

    @classmethod
    def _stays_in_folder(cls, member: tarfile.TarInfo, root: Path, allowed: set) -> bool:
        """Whether a member of a copy lands inside one of the model's folders.

        The `data` filter alone keeps a member inside the staging folder, not inside the model's
        own folder: a link to `..` there, then a file through it, once put a folder of the
        client's choosing beside the model's, and `_merge` moved it into the cache.

        Args:
            member: The member about to be extracted.
            root: The staging folder, resolved.
            allowed: The names of the model's folders.

        Returns:
            bool: True for a folder, file or link of the cache's own shape: the top is one of the
            model's folders, no `..`, nothing below a link, and links only from a snapshot to a
            blob of the same folder (`snapshots/<revision>/…/<file> -> ../../blobs/<file>`).
        """
        parts = PurePosixPath(member.name).parts
        if not parts or parts[0] not in allowed or PARENT in parts or member.islnk():
            return False
        top, *below = parts
        if not below:
            return member.isdir()
        kind, *rest = below
        if kind == BLOBS and not (member.isreg() and len(rest) == 1 if rest else member.isdir()):
            return False
        if member.issym():
            target = PurePosixPath(member.linkname).parts
            if (
                kind != SNAPSHOTS
                or not rest[1:]
                or target[:-1] != (PARENT,) * len(rest) + (BLOBS,)
                or target[-1] in (".", PARENT)
                or _WINDOWS_PATH.search(target[-1])
            ):
                return False
        place = root.joinpath(*parts)
        return place.parent.resolve().is_relative_to(root / top) and not place.is_symlink()

    @classmethod
    def _verify(cls, staging: Path) -> str | None:
        """Checks every content-addressed file against its name."""
        for blob in staging.glob("*/blobs/*"):
            if not blob.is_file() or blob.is_symlink():
                continue
            # A large file's blob is named by its SHA-256, any other by its Git SHA-1.
            git = GIT_BLOB.fullmatch(blob.name) is not None
            named = git or LFS_BLOB.fullmatch(blob.name) is not None
            if named and cls._file_digest(blob, git_blob=git) != blob.name:
                return f"{blob.relative_to(staging)} does not match its checksum"
        return None

    @classmethod
    def _sha256(cls, path: Path) -> str:
        """SHA-256 of a file's contents."""
        return cls._file_digest(path, git_blob=False)

    @staticmethod
    def _file_digest(path: Path, *, git_blob: bool) -> str:
        """Hash a payload using its hub identity (Git SHA-1 or SHA-256)."""
        digest = (
            hashlib.sha1(f"blob {path.stat().st_size}\0".encode(), usedforsecurity=False)
            if git_blob
            else hashlib.sha256()
        )
        with path.open("rb") as stream:
            for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                digest.update(chunk)
        return digest.hexdigest()

    @classmethod
    def _merge(cls, staging: Path, hub: Path) -> tuple:
        """Moves staged files and links into missing or damaged entries in the cache.

        Returns:
            tuple: (files added, files already there).
        """
        added = kept = 0
        for path in sorted(staging.rglob("*"), key=lambda p: (len(p.parts), str(p))):
            if path.is_dir() and not path.is_symlink():
                continue
            target = hub / path.relative_to(staging)
            if (target.exists() or target.is_symlink()) and not cls._repairs(path, target, hub):
                kept += 1
                continue
            target.parent.mkdir(parents=True, exist_ok=True)
            Path(path).replace(target)
            added += 1
        return added, kept

    @classmethod
    def _repairs(cls, staged: Path, target: Path, hub: Path) -> bool:
        """Whether a received file can replace a damaged blob or plain snapshot file."""
        parts = target.relative_to(hub).parts
        if len(parts) >= _SNAPSHOT_FILE_MIN_DEPTH and parts[1] == SNAPSHOTS:
            return cls._repairs_snapshot(staged, target, hub.resolve() / parts[0] / BLOBS)
        files = staged.is_file() and target.is_file()
        if not files or staged.is_symlink() or target.is_symlink() or target.parent.name != BLOBS:
            return False
        name = target.name
        # A large file's blob is named by its SHA-256, any other by its Git SHA-1.
        if not (LFS_BLOB.fullmatch(name) or GIT_BLOB.fullmatch(name)):
            return False
        git = GIT_BLOB.fullmatch(name) is not None
        return (
            cls._file_digest(target, git_blob=git) != name
            and cls._file_digest(staged, git_blob=git) == name
        )

    @classmethod
    def _repairs_snapshot(cls, staged: Path, target: Path, blobs: Path) -> bool:
        """Compare a received plain file to the cache entry without reading outside its blobs."""
        if staged.is_symlink() or not staged.is_file():
            return False
        cached = target
        if target.is_symlink():
            try:
                cached = target.resolve()
            except (OSError, RuntimeError):
                return False
            if cached.parent != blobs:
                return False
            if not cached.exists():
                return True
        return cached.is_file() and (
            cached.stat().st_size != staged.stat().st_size
            or cls._sha256(cached) != cls._sha256(staged)
        )
