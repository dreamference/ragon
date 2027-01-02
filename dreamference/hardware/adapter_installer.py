"""Installing and removing adapters (specs/DREAMFERENCE_RAGON_ADAPTERS.md §6.2, §6.3).

`install` is the only adapter step that reaches the network, and only when a person runs it. In
order, each step stopping the install: resolve the name in the release's catalogue (or take
`--repo <org>/<repo>@<commit>`, never a branch); fetch `manifest.json` and its signature alone;
check the manifest's pin, the manifest itself, the signature (unless third-party, which a person
confirms by typing the name) and the base it was made for; then fetch exactly the files the
manifest lists (`allow_patterns`, so a file added to the repository later, or a `.py`, never
reaches the disk) and check every one of them, and that the engine loads the adapter; only then
record it. The files stay where the model's are, as a snapshot of the Hugging Face hub cache at the pinned commit.
"""

import dataclasses
import datetime
import logging
import os
import shutil
import stat
from collections.abc import Callable
from pathlib import Path
from typing import TYPE_CHECKING, Final

from dreamference.hardware.adapter_catalog import AdapterCatalog
from dreamference.hardware.adapter_engine_rules import AdapterEngineRules
from dreamference.hardware.adapter_manifest import (
    MANIFEST_FILE,
    NAME,
    REVISION,
    SIGNATURE_FILE,
    AdapterManifest,
)
from dreamference.hardware.adapter_store import TRUST_DREAMFERENCE, TRUST_THIRD_PARTY, AdapterStore
from dreamference.hardware.adapter_verifier import AdapterVerifier
from dreamference.hardware.model_downloader import ModelDownloader

if TYPE_CHECKING:
    from huggingface_hub import DeleteCacheStrategy

GIB: Final[int] = 1024**3
DISK_MARGIN: Final[int] = 2 * GIB
VERSION_SEPARATOR: Final[str] = "@"


class AdapterInstaller:
    """`ragon-admin adapter install`, `remove` and `verify`."""

    @classmethod
    def install(
        cls,
        spec: str | None,
        repo: str | None,
        base: dict[str, str] | None,
        confirm: Callable[[AdapterManifest], bool] | None = None,
        token: str | None = None,
    ) -> dict[str, object]:
        """Installs an adapter.

        Args:
            spec: `<name>[@<version>]` from the catalogue, or None with `repo`.
            repo: `<org>/<repo>@<commit>`, or None with `spec`.
            base: The served base (`AdapterVerifier.served_base()`), with `engine` where one is
                configured.
            confirm: For a third-party adapter, asks the person and says whether they typed its
                name; None for an adapter that must be signed by Dreamference.
            token: A Hugging Face token, for a private repository.

        Returns:
            dict[str, object]: The entry recorded in the installed set.

        Raises:
            ValueError: With the reason nothing was installed.
        """
        source, commit, pin = cls._resolve(spec, repo, base)
        folder = cls.fetch(source, commit, [MANIFEST_FILE, SIGNATURE_FILE], token)
        third_party = confirm is not None
        manifest = AdapterVerifier.check_manifest(
            folder, signed=not third_party, manifest_sha256=pin
        )
        problem = AdapterVerifier.base_problem(manifest, base)
        if problem:
            raise ValueError(problem)
        cls._check_name(manifest, source)
        if confirm is not None and not confirm(manifest):
            raise ValueError("not confirmed; nothing was installed")
        folder = cls.fetch(
            source, commit, [MANIFEST_FILE, SIGNATURE_FILE, *manifest.all_files()], token
        )
        manifest = AdapterVerifier.check_files(folder, signed=not third_party, manifest_sha256=pin)
        problem = AdapterEngineRules.problem(folder, base)
        if problem:
            raise ValueError(problem)
        entry = cls.entry(
            manifest,
            source,
            commit,
            folder,
            TRUST_THIRD_PARTY if third_party else TRUST_DREAMFERENCE,
        )
        AdapterStore.put(entry)
        return entry

    @classmethod
    def entry(
        cls, manifest: AdapterManifest, repo: str, commit: str, folder: Path, trust: str
    ) -> dict[str, object]:
        """The installed set's record of a verified adapter.

        Args:
            manifest: Its verified manifest.
            repo: Its repository.
            commit: The commit installed.
            folder: Its snapshot folder.
            trust: `dreamference` or `third-party`.

        Returns:
            dict[str, object]: The entry.
        """
        hub = ModelDownloader.get_hf_cache_dir()
        snapshot = folder.relative_to(hub).as_posix() if folder.is_relative_to(hub) else str(folder)
        return {
            "name": manifest.name,
            "version": manifest.version,
            "display_name": manifest.display_name,
            "description": manifest.description,
            "repo": repo,
            "commit": commit,
            "snapshot": snapshot,
            "manifest_sha256": AdapterVerifier.file_digest(folder / MANIFEST_FILE),
            "trust": trust,
            "base_repo": manifest.base_repo,
            "base_revision": manifest.base_revision,
            "base_digest": manifest.base_digest,
            "rank": manifest.rank,
            "target_modules": list(manifest.target_modules),
            "files": manifest.all_files(),
            "signer": manifest.signer,
            "installed": datetime.datetime.now(datetime.UTC).strftime("%Y-%m-%dT%H:%M:%SZ"),
        }

    @classmethod
    def folder_of(cls, entry: dict[str, object]) -> Path:
        """An installed adapter's snapshot folder on this machine.

        Args:
            entry: Its entry in the installed set.

        Returns:
            Path: The folder.
        """
        snapshot = Path(str(entry.get("snapshot") or ""))
        return snapshot if snapshot.is_absolute() else ModelDownloader.get_hf_cache_dir() / snapshot

    @classmethod
    def verify(cls, entry: dict[str, object], base: dict[str, str] | None) -> str | None:
        """Checks an installed adapter again: files, signature, configuration, base and engine.

        Args:
            entry: Its entry in the installed set.
            base: The served base, with `engine` where one is chosen.

        Returns:
            str | None: None when it may be served; otherwise the reason.
        """
        try:
            manifest = AdapterVerifier.check_files(
                cls.folder_of(entry),
                signed=entry.get("trust") != TRUST_THIRD_PARTY,
                manifest_sha256=str(entry.get("manifest_sha256") or "") or None,
            )
        except ValueError as error:
            return str(error)
        if manifest.name != entry.get("name"):
            return f"its manifest names {manifest.name}, not {entry.get('name')}"
        return AdapterVerifier.base_problem(manifest, base) or AdapterEngineRules.problem(
            cls.folder_of(entry), base
        )

    @classmethod
    def remove(cls, name: str) -> bool:
        """Removes an adapter: its snapshot, then its entry.

        The entry goes last because it alone says which snapshot to delete: a removal that was
        interrupted is finished by running it again.

        Args:
            name: The installed name.

        Returns:
            bool: Whether it was installed.

        Raises:
            ValueError: When files could not be deleted; the entry stays, for the next run.
        """
        entry = AdapterStore.get(name)
        if entry is None:
            return False
        cls.delete_snapshot(str(entry.get("repo") or ""), str(entry.get("commit") or ""))
        try:
            AdapterStore.drop(name)
        except OSError as error:
            raise ValueError(f"the installed set could not be updated ({error})") from error
        return True

    @classmethod
    def fetch(cls, repo: str, commit: str, files: list[str], token: str | None) -> Path:
        """Downloads named files of a repository at a commit into the hub cache.

        Args:
            repo: The repository.
            commit: The commit.
            files: Exactly the files to fetch (`allow_patterns`).
            token: A Hugging Face token, or None.

        Returns:
            Path: The snapshot folder.

        Raises:
            ValueError: When the download failed.
        """
        try:
            from huggingface_hub import snapshot_download
        except ImportError as error:
            raise ValueError(
                "huggingface_hub is not installed: `pip install huggingface_hub`"
            ) from error
        try:
            folder = snapshot_download(
                repo_id=repo, revision=commit, allow_patterns=files, token=token
            )
        except (OSError, ValueError) as error:
            raise ValueError(f"the download from {repo}@{commit[:12]} failed ({error})") from error
        return Path(folder)

    @classmethod
    def delete_snapshot(cls, repo: str, commit: str) -> None:
        """Deletes one snapshot, or what an interrupted deletion left of it.

        The library's own plan cannot be run twice: it skips a repository with a dangling link,
        and it deletes the links before the blobs, which nothing names afterwards. So the plan is
        made here from the folders and the library carries it out, in an order that a second run
        can pick up anywhere: the blobs no other snapshot links to, while this one's links still
        name them, then the snapshot and its refs. A repository with no other snapshot goes whole.

        A step that leaves a file stops the deletion: a blob whose links are gone is found by no
        later run. A folder of the repository that cannot be read stops it before the first step:
        it may hold another revision that uses the same blobs. The other repositories of the cache
        are not looked at: no file of theirs is this one's.

        Args:
            repo: The repository.
            commit: The commit whose snapshot goes.

        Raises:
            ValueError: When files of the snapshot stay; it names them and the reason.
        """
        hub = ModelDownloader.get_hf_cache_dir()
        folder = hub / f"models--{repo.replace('/', '--')}"
        if not REVISION.fullmatch(commit) or not cls._on_disk(folder):
            return
        snapshot = folder / "snapshots" / commit
        own = {snapshot}
        try:
            if folder.is_symlink():
                raise ValueError(f"the cache repository is a symbolic link: {folder}")
            present = cls._listed(folder)
            from huggingface_hub import DeleteCacheStrategy

            nothing = DeleteCacheStrategy(
                expected_freed_size=0,
                blobs=frozenset(),
                refs=frozenset(),
                repos=frozenset(),
                snapshots=frozenset(),
            )
            if hasattr(nothing, "cache_dir"):
                # From this the library finds its store of files shared by repositories, and
                # deletes there what no repository uses; its older versions have no such store.
                nothing = dataclasses.replace(nothing, cache_dir=hub)
            others = [
                path
                for path in present
                # `stat` raises where `is_dir` says no: a link to a folder out of reach.
                if path.parent == snapshot.parent
                and path.name != commit
                and stat.S_ISDIR(path.stat().st_mode)
            ]
            blobs = cls._linked_blobs(folder, snapshot).difference(
                *(cls._linked_blobs(folder, other) for other in others)
            )
            refs = {
                path
                for path in present
                if folder / "refs" in path.parents
                and path.is_file()
                and path.read_bytes().strip() == commit.encode()
            }
            own = {snapshot, *blobs, *refs} if others else {folder}
            for blob in sorted(blobs):
                cls._delete(dataclasses.replace(nothing, blobs=frozenset({blob})), [blob])
            if others:
                last = dataclasses.replace(
                    nothing,
                    snapshots=frozenset({snapshot} if snapshot.is_dir() else ()),
                    refs=frozenset(refs),
                )
                cls._delete(last, [snapshot, *sorted(refs)])
            else:
                cls._delete(dataclasses.replace(nothing, repos=frozenset({folder})), [folder])
        except (ImportError, OSError, ValueError) as error:
            files = "".join(f"\n    {path}" for path in cls._files_left(own) or [folder])
            raise ValueError(f"these files could not be deleted ({error}):{files}") from error

    @classmethod
    def _delete(cls, plan: "DeleteCacheStrategy", paths: list[Path]) -> None:
        """Has the hub library carry out a deletion, and raises when a path is still there.

        The library logs a refused deletion with its traceback and goes on. That log is kept off
        the terminal, and deleting what it left once more raises the reason.

        Args:
            plan: The library's deletion plan.
            paths: The files and folders the plan names.

        Raises:
            OSError: The reason a path could not be deleted.
        """
        logger = logging.getLogger("huggingface_hub")
        level = logger.level
        logger.setLevel(logging.CRITICAL)
        try:
            plan.execute()
        finally:
            logger.setLevel(level)
        for path in paths:
            if path.is_dir() and not path.is_symlink():
                shutil.rmtree(path)
            elif cls._on_disk(path):
                path.unlink()

    @classmethod
    def _on_disk(cls, path: Path) -> bool:
        """Whether a path is there, a dangling link included.

        Args:
            path: The path.

        Returns:
            bool: False only when it is known to be gone, not when its folder cannot be read.
        """
        try:
            path.lstat()
        except (FileNotFoundError, NotADirectoryError):
            return False
        except OSError:
            return True
        return True

    @classmethod
    def _files_left(cls, paths: set[Path]) -> list[Path]:
        """The files still on disk at or under some paths.

        Args:
            paths: Files and folders.

        Returns:
            list[Path]: The files; a folder itself when no file in it can be listed.
        """
        left: set[Path] = set()
        for path in paths:
            if cls._on_disk(path):
                inside = [Path(root, name) for root, _, names in os.walk(path) for name in names]
                left.update(inside or [path])
        return sorted(left)

    @classmethod
    def _listed(cls, folder: Path) -> list[Path]:
        """Everything in a folder at any depth; links are listed, not followed.

        `Path.glob` and `Path.rglob` pass over a folder they may not read, so it looks empty.

        Args:
            folder: The folder; one that is not there holds nothing.

        Returns:
            list[Path]: The files, folders and links in it.

        Raises:
            OSError: When a folder cannot be listed or an entry cannot be looked at.
        """

        def refuse(error: OSError) -> None:
            if not isinstance(error, (FileNotFoundError, NotADirectoryError)):
                raise error

        paths = [
            Path(root, name)
            for root, folders, files in os.walk(folder, onerror=refuse)
            for name in (*folders, *files)
        ]
        for path in paths:
            path.lstat()  # a folder may give its names and still refuse a look at them
        return paths

    @classmethod
    def _linked_blobs(cls, folder: Path, snapshot: Path) -> set[Path]:
        """The blobs of a cached repository that a snapshot links to and that still exist.

        Args:
            folder: The repository's folder in the hub cache.
            snapshot: One of its snapshots; it may be missing.

        Returns:
            set[Path]: Paths in the repository's `blobs` folder, never one outside it.
        """
        kept = folder / "blobs"
        # One hop only: a blob may itself be a link into the cache's store shared by repositories.
        targets = [
            (link.parent, link.readlink()) for link in cls._listed(snapshot) if link.is_symlink()
        ]
        blobs = {
            kept / target.name
            for parent, target in targets
            if (parent / target.parent).resolve() == kept.resolve()
        }
        return {blob for blob in blobs if cls._on_disk(blob)}

    @classmethod
    def free_space_problem(cls, size: int) -> str | None:
        """Checks the disk before a download.

        Args:
            size: The bytes about to be fetched.

        Returns:
            str | None: The reason the disk is too full, or None.
        """
        hub = ModelDownloader.get_hf_cache_dir()
        existing = hub if hub.exists() else hub.parent if hub.parent.exists() else Path.home()
        free = shutil.disk_usage(existing).free
        if free < size + DISK_MARGIN:
            return f"the disk has {free / GIB:.1f} GiB free; the adapter needs {(size + DISK_MARGIN) / GIB:.1f}"
        return None

    @classmethod
    def _resolve(
        cls, spec: str | None, repo: str | None, base: dict[str, str] | None
    ) -> tuple[str, str, str | None]:
        """Turns the command's arguments into a repository, a commit and the manifest's pin.

        Args:
            spec: `<name>[@<version>]`, or None.
            repo: `<org>/<repo>@<commit>`, or None.
            base: The served base.

        Returns:
            tuple[str, str, str | None]: Repository, commit, and the catalogue's manifest sha256
            (None for `--repo`).

        Raises:
            ValueError: When the name is unknown, the base is another, or the disk is full.
        """
        if repo is not None:
            source, commit = AdapterCatalog.parse_repo(repo)
            # No catalogue entry gives its size before the manifest is fetched: keep the margin.
            problem = cls.free_space_problem(0)
            if problem:
                raise ValueError(problem)
            return source, commit, None
        name, _, version = (spec or "").partition(VERSION_SEPARATOR)
        entry = AdapterCatalog.find(name, version or None)
        if entry is None:
            raise ValueError(
                f"{spec} is not in this release's catalogue (`ragon-admin adapter list --available`); "
                "an adapter published since installs with --repo <org>/<repo>@<commit>"
            )
        if base is not None and entry.get("base_alias") != base["key"]:
            raise ValueError(
                f"base mismatch: {name} is made for {entry.get('base_alias')}; "
                f"this machine serves {base['key']}"
            )
        size = entry.get("size")
        problem = cls.free_space_problem(size if isinstance(size, int) else 0)
        if problem:
            raise ValueError(problem)
        return str(entry["repo"]), str(entry["commit"]), str(entry["manifest_sha256"])

    @classmethod
    def _check_name(cls, manifest: AdapterManifest, repo: str) -> None:
        """Refuses a name that another repository's adapter already holds here.

        Args:
            manifest: The adapter's manifest.
            repo: Where it comes from.

        Raises:
            ValueError: When the name is taken.
        """
        if not NAME.fullmatch(manifest.name):
            raise ValueError(f"{manifest.name!r} is not a name an adapter may have")
        existing = AdapterStore.get(manifest.name)
        if existing is not None and existing.get("repo") != repo:
            raise ValueError(
                f"an adapter named {manifest.name} is installed from {existing.get('repo')}: "
                f"`ragon-admin adapter remove {manifest.name}` first"
            )
