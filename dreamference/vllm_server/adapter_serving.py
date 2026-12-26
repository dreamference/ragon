"""Serving installed adapters on the model server (specs/DREAMFERENCE_RAGON_ADAPTERS.md §8).

The LoRA flags are launch flags, so they come from the registry (the recipe's `lora` key), and
they are passed only when an adapter is installed for the model being launched: until then the
launch line is exactly what it was, with nothing to recompile and nothing for the recipe drift
check to report. With adapters, `server start` checks every installed one again (signature, files,
configuration, base), gives the engine those that pass at its start (their modules fix the GPU
pool's module set, which a later load cannot widen), adds the adapters' runtime patch to the
file mounted over the image's `/v1/responses`, starts the engine with an API key only the gate
holds, and writes the verified list the gate loads from. Adapters need the gate: a launch without it serves none.
"""

import json
import os
import secrets
import shutil
import time
from collections.abc import Iterator
from contextlib import contextmanager, suppress
from pathlib import Path, PurePosixPath
from typing import IO, Any, ClassVar, Final

from dreamference.config.file_lock import FileLock
from dreamference.hardware.adapter_installer import AdapterInstaller
from dreamference.hardware.adapter_store import AdapterStore
from dreamference.hardware.adapter_verifier import AdapterVerifier
from dreamference.hardware.model_downloader import ModelDownloader
from dreamference.hardware.model_matrix_registry import (
    ENGINE_FEATURE_ADAPTERS,
    ModelMatrixRegistry,
)
from dreamference.link_or_copy import NO_SYMLINKS
from dreamference.vllm_server.model_gate_adapters import (
    ENGINE_FIELD,
    ENGINE_RAGON,
    KEY_FILE,
    LIBRARY_NAME_FIELD,
    LIST_FILE,
)
from dreamference.vllm_server.ragon_serve_launch_builder import RagonServeLaunchBuilder
from dreamference.vllm_server.sglang_runtime_patcher import SGLangRuntimePatcher

DEFAULT_MAX_LOADED: Final[int] = 8
FILE_MODE: Final[int] = 0o600
GIB: Final[float] = float(1024**3)
LIBRARY_PREFIX: Final[str] = "lora."
LIBRARY_HUB_FIELD: Final[str] = "library_hub"
LINKS_FILE: Final[str] = "library-links.json"
WINDOWS_OS: Final[str] = "nt"
# Where Windows refuses symbolic links: the gate's own library, and its name in the container.
OWN_LIBRARY: Final[str] = "adapter-library"
CONTAINER_OWN_LIBRARY: Final[str] = "/ragon-adapters"
LIBRARY_FIELD: Final[str] = "library"  # in the gate's list: the folder of the start that wrote it
LOCK_POLL_S: Final[float] = 0.1


def say(message: str) -> None:
    """Prints one line with Rich's markup.

    Rich is imported here, not at the top: every `ragon-admin` command imports this module
    (tests/test_cli_startup.py).
    """
    from rich.console import Console

    Console().print(message)


class AdapterServing:
    """Decides which adapters a launch serves, and prepares what serving them needs."""

    # Verification results within one process, keyed by what would change them: the launch
    # command is built more than once per start (and by the drift check), the files are hashed once.
    checked: ClassVar[dict[tuple[object, ...], str | None]] = {}

    @classmethod
    def gate_dir(cls) -> Path:
        """The gate's state folder, where the list and the engine's key are written.

        Returns:
            Path: `ModelGate`'s folder.
        """
        from dreamference.vllm_server.model_gate import GATE_DIR

        return GATE_DIR

    @classmethod
    def launch_adapters(cls, model_key: str) -> list[dict[str, object]]:
        """The installed adapters a launch of a model serves: those that pass every check.

        Args:
            model_key: The model being launched.

        Returns:
            list[dict[str, object]]: Their installed entries, by name; empty when the model's
            recipe serves no adapters or none is installed for it.
        """
        if ModelMatrixRegistry.get_lora_recipe(model_key) is None:
            return []
        base = AdapterVerifier.base_for(model_key)
        if base is None:
            return []
        chosen = []
        for name, entry in sorted(AdapterStore.entries().items()):
            if (entry.get("base_repo"), entry.get("base_revision")) != (
                base["repo"],
                base["revision"],
            ):
                continue
            problem = cls.problem(entry, base)
            if problem is None:
                chosen.append(entry)
            else:
                say(f"⚠️  The adapter {name} is not served: {problem}")
        return chosen

    @classmethod
    def problem(cls, entry: dict[str, object], base: dict[str, str]) -> str | None:
        """An installed adapter's check, remembered for files that have not changed.

        Args:
            entry: Its installed entry.
            base: The base being launched.

        Returns:
            str | None: Why it is not served, or None.
        """
        folder = AdapterInstaller.folder_of(entry)
        stamps = []
        for relative in sorted(entry.get("files") or {}):  # type: ignore[call-overload]
            try:
                stat = (folder / relative).stat()
                stamps.append((relative, stat.st_size, stat.st_mtime_ns))
            except OSError:
                stamps.append((relative, -1, -1))
        key = (entry.get("name"), entry.get("manifest_sha256"), base["revision"], tuple(stamps))
        if key not in cls.checked:
            cls.checked[key] = AdapterInstaller.verify(entry, base)
        return cls.checked[key]

    @classmethod
    def container_path(cls, entry: dict[str, object]) -> str:
        """Where the engine's container (and the gate's) finds an adapter's snapshot.

        Args:
            entry: Its installed entry.

        Returns:
            str: The snapshot under the container's hub mount.
        """
        return f"{ModelDownloader.CONTAINER_HF_HUB_DIR}/{entry['snapshot']}"

    @classmethod
    def server_args(cls, recipe: dict[str, Any], adapters: list[dict[str, object]]) -> list[str]:
        """The SGLang flags that serve the adapters, from the recipe's `lora` key.

        Args:
            recipe: The model's launch overrides.
            adapters: `launch_adapters()`'s answer.

        Returns:
            list[str]: Nothing without adapters; otherwise LoRA on, its pool, the adapters given at
            start (at most as many as the engine holds) and the engine's key.
        """
        lora = recipe.get("lora")
        if not adapters or not isinstance(lora, dict):
            return []
        loaded = int(lora.get("max_loaded_loras", DEFAULT_MAX_LOADED))
        at_start = [f"{entry['name']}={cls.container_path(entry)}" for entry in adapters[:loaded]]
        return [
            "--enable-lora",
            "--max-lora-rank",
            str(lora["max_lora_rank"]),
            "--max-loras-per-batch",
            str(lora["max_loras_per_batch"]),
            "--max-loaded-loras",
            str(loaded),
            # An adapter key the loader cannot place is an error, never an adapter silently dropped.
            "--lora-strict-loading",
            "--lora-paths",
            *at_start,
            "--api-key",
            cls.engine_key(),
        ]

    @classmethod
    def ragon_serves(cls, recipe: dict[str, Any]) -> bool:
        """Whether a recipe is ragon-serve's and its pinned build lists the adapters feature.

        Args:
            recipe: The model's launch overrides for the chosen engine.

        Returns:
            bool: True when ragon-serve serves adapters at this launch.
        """
        return RagonServeLaunchBuilder.is_ragon(recipe) and ENGINE_FEATURE_ADAPTERS in (
            recipe.get("engine_features") or []
        )

    @classmethod
    def library_name(cls, entry: dict[str, object]) -> str:
        """The one name an adapter has in ragon-serve's library, which is the hub.

        Args:
            entry: Its installed entry.

        Returns:
            str: The link `link_library()` makes for it.
        """
        return f"{LIBRARY_PREFIX}{entry['name']}"

    @classmethod
    def link_library(cls, adapters: list[dict[str, object]]) -> str:
        """Links each adapter's snapshot into the hub under its library name.

        ragon-serve takes one name per adapter and loads only what resolves inside
        `--lora-library`. A snapshot sits two folders down and its files link to `blobs` beside
        them, so the library has to be the hub and each adapter needs a name at its top. The links
        are relative, so they resolve in the container as they do here. Only links on record as made
        here are removed or replaced. A link that already is the one this start would make is kept
        and recorded: older versions made them without a record.

        Args:
            adapters: The adapters this start serves.

        Returns:
            str: The host hub where these aliases were prepared.

        Raises:
            OSError: A link or the ownership record cannot be used, or a snapshot is outside the
                hub the container sees.
        """
        planned = cls._planned_links(adapters)
        hub = ModelDownloader.get_hf_cache_dir().resolve()
        hub_key = str(hub)
        records = cls._read_links()
        owned = records[hub_key] if hub_key in records else cls._listed_links(hub_key)
        kept = cls._sweep_library(hub, planned, owned)
        records[hub_key] = dict(kept)
        cls._write_links(records)
        for name, target in planned.items():
            if name in kept:
                continue
            records[hub_key][name] = target
            cls._write_links(records)
            try:
                (hub / name).symlink_to(target, target_is_directory=True)
            except BaseException:
                records[hub_key].pop(name, None)
                with suppress(OSError):
                    cls._write_links(records)
                raise
        return hub_key

    @classmethod
    def _planned_links(cls, adapters: list[dict[str, object]]) -> dict[str, str]:
        """Maps each served adapter's hub link name to its relative snapshot target."""
        planned: dict[str, str] = {}
        for entry in adapters:
            snapshot = str(entry["snapshot"])
            if Path(snapshot).is_absolute() or PurePosixPath(snapshot).is_absolute():
                raise OSError(f"{entry['name']} is outside the hub")
            planned[cls.library_name(entry)] = cls._link_target(snapshot)
        return planned

    @classmethod
    def _sweep_library(
        cls, hub: Path, planned: dict[str, str], owned: dict[str, str]
    ) -> dict[str, str]:
        """Unlinks the owned symlinks in `hub` that are stale and returns those already right."""
        kept: dict[str, str] = {}
        for existing in hub.glob(f"{LIBRARY_PREFIX}*"):
            if not existing.is_symlink():
                continue
            try:
                target = str(existing.readlink())
            except OSError:
                continue
            if target == planned.get(existing.name):
                kept[existing.name] = target
            elif target == owned.get(existing.name):
                existing.unlink()
        return kept

    @classmethod
    def _listed_links(cls, hub_key: str) -> dict[str, str]:
        """Reads the last published aliases only if the list identifies this host hub."""
        try:
            record = json.loads((cls.gate_dir() / LIST_FILE).read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return {}
        if not isinstance(record, dict) or record.get(LIBRARY_HUB_FIELD) != hub_key:
            return {}
        adapters = record.get("adapters")
        if not isinstance(adapters, dict):
            return {}
        mount = f"{ModelDownloader.CONTAINER_HF_HUB_DIR}/"
        links: dict[str, str] = {}
        for entry in adapters.values():
            if not isinstance(entry, dict) or not entry.get(LIBRARY_NAME_FIELD):
                continue
            path = str(entry.get("path"))
            if path.startswith(mount):
                links[str(entry[LIBRARY_NAME_FIELD])] = cls._link_target(path.removeprefix(mount))
        return links

    @staticmethod
    def _link_target(snapshot: str) -> str:
        """A snapshot's path in the hub as a link here spells it."""
        return str(Path(snapshot)) if os.name == WINDOWS_OS else snapshot

    @classmethod
    def _read_links(cls) -> dict[str, dict[str, str]]:
        """Reads the hub symlinks earlier starts created, keyed by hub path."""
        path = cls.gate_dir() / LINKS_FILE
        try:
            raw = json.loads(path.read_text(encoding="utf-8"))
        except FileNotFoundError:
            return {}
        except ValueError as error:
            raise OSError(f"{LINKS_FILE} is not valid") from error
        if not isinstance(raw, dict):
            raise OSError(f"{LINKS_FILE} is not valid")
        return {cls._str_key(hub_key): cls._str_map(mapping) for hub_key, mapping in raw.items()}

    @staticmethod
    def _str_key(value: object) -> str:
        """Validates a string key in the link ownership record."""
        if not isinstance(value, str):
            raise OSError(f"{LINKS_FILE} is not valid")
        return value

    @classmethod
    def _str_map(cls, value: object) -> dict[str, str]:
        """Validates a `{link_name: target}` mapping in the link ownership record."""
        if not isinstance(value, dict):
            raise OSError(f"{LINKS_FILE} is not valid")
        return {cls._str_key(name): cls._str_key(target) for name, target in value.items()}

    @classmethod
    def _write_links(cls, records: dict[str, dict[str, str]]) -> None:
        """Replaces the link ownership record whole, 0600 from its first byte."""
        path = cls.gate_dir() / LINKS_FILE
        path.parent.mkdir(parents=True, exist_ok=True)
        staging = path.with_name(f".{path.name}.{secrets.token_hex(8)}.tmp")
        descriptor = os.open(staging, os.O_WRONLY | os.O_CREAT | os.O_EXCL, FILE_MODE)
        try:
            with os.fdopen(descriptor, "w", encoding="utf-8") as handle:
                json.dump(records, handle, indent=2, sort_keys=True)
            staging.replace(path)
        except BaseException:
            with suppress(OSError):
                staging.unlink(missing_ok=True)
            raise

    @classmethod
    def listed_library(cls) -> Path | None:
        """The library in the gate's own folder that the gate's list names, if it names one.

        Returns:
            Path | None: The folder; None where the hub is the library, as everywhere but on
            Windows without the right to make symbolic links.
        """
        try:
            record = json.loads((cls.gate_dir() / LIST_FILE).read_text(encoding="utf-8"))
            folder = cls.gate_dir() / OWN_LIBRARY / str(record[LIBRARY_FIELD])
        except (OSError, ValueError, KeyError, TypeError):
            return None
        return folder if folder.is_dir() else None

    @classmethod
    def library_mounts(cls, library: Path | None) -> list[str]:
        """The engine's extra mount: a library of the gate's own, read-only.

        Args:
            library: The start's library, or None where the hub is it.

        Returns:
            list[str]: The mount, or nothing.
        """
        return ["-v", f"{library}:{CONTAINER_OWN_LIBRARY}:ro"] if library else []

    @classmethod
    @contextmanager
    def _locked(cls) -> Iterator[None]:
        """Holds this gate's adapter lock: one start at a time writes its library and list."""
        cls.gate_dir().mkdir(parents=True, exist_ok=True)
        path = cls.gate_dir() / f"{OWN_LIBRARY}.lock"
        with path.open("a+", encoding="utf-8") as handle:
            cls._wait_for(handle)
            try:
                yield
            finally:
                FileLock.unlock(handle)

    @classmethod
    def _list_stamp(cls) -> tuple[int, int] | None:
        """What changes when the gate's list is written again; None without one."""
        try:
            status = (cls.gate_dir() / LIST_FILE).stat()
        except OSError:
            return None
        return status.st_ino, status.st_mtime_ns

    @classmethod
    def sweep_libraries(cls, keep: object = None) -> None:
        """Removes libraries no engine reads any more: earlier starts' and unfinished ones.

        Called once the old engine is gone, never before. The list's library stays. A folder that
        cannot be removed stays for the next start.

        Args:
            keep: `prepare()`'s answer for this start; its library stays too.
        """
        root = cls.gate_dir() / OWN_LIBRARY
        if not root.is_dir():
            return
        try:
            with cls._locked():
                kept = (cls.listed_library(), keep)
                for folder in [each for each in root.iterdir() if each not in kept]:
                    shutil.rmtree(folder, ignore_errors=True)
        except OSError:
            return

    @classmethod
    def _links_refused(cls) -> bool:
        """Whether Windows refuses a symbolic link in the hub, for this account or its drive.

        Asked with a link made there and taken away again; a refused one leaves nothing behind.

        Returns:
            bool: True when the library has to be the gate's own.

        Raises:
            OSError: The link failed for another reason; the start reports that one.
        """
        if os.name != WINDOWS_OS:
            return False
        hub = ModelDownloader.get_hf_cache_dir()
        hub.mkdir(parents=True, exist_ok=True)
        probe = hub / f".{OWN_LIBRARY}.{os.getpid()}"
        try:
            probe.symlink_to(OWN_LIBRARY)
        except OSError as error:
            if getattr(error, "winerror", None) in NO_SYMLINKS:
                return True
            raise
        probe.unlink()
        return False

    @classmethod
    def _fill_own_library(cls, model_key: str, adapters: list[dict[str, object]]) -> Path:
        """Makes a new library in the gate's own folder and publishes it; the hub is only read.

        Every start has a folder of its own, filled beside its name and renamed when whole, so a
        published library is never touched: a start that fails or dies leaves it complete.

        Args:
            model_key: The model being launched.
            adapters: The adapters this start serves.

        Returns:
            Path: The library the gate's list now names.

        Raises:
            OSError: They cannot be served; this library is not left.
        """
        root = cls.gate_dir() / OWN_LIBRARY
        token = secrets.token_hex(8)
        unfinished, folder = root / f".{token}.part", root / token
        try:
            for entry in adapters:
                cls._copy_files(entry, unfinished / cls.library_name(entry))
            unfinished.replace(folder)
            cls._publish_ragon(model_key, adapters, token)
        except OSError:
            shutil.rmtree(unfinished, ignore_errors=True)
            shutil.rmtree(folder, ignore_errors=True)
            raise
        return folder

    @staticmethod
    def _wait_for(handle: IO[str]) -> None:
        """Takes the lock however long its holder copies; `lock()` waits ten seconds on Windows."""
        while True:
            try:
                FileLock.lock(handle, wait=False)
                return
            except BlockingIOError:
                time.sleep(LOCK_POLL_S)

    @classmethod
    def _copy_files(cls, entry: dict[str, object], folder: Path) -> None:
        """Puts the files of an adapter's list into a new folder: hard links, or else copies.

        Args:
            entry: Its installed entry.
            folder: The adapter's folder in the gate's own library.

        Raises:
            OSError: A file is missing, cannot be copied, or is not one of the hub's.
        """
        hub = ModelDownloader.get_hf_cache_dir().resolve()
        snapshot = AdapterInstaller.folder_of(entry)
        if not snapshot.resolve().is_relative_to(hub):
            raise OSError(f"{entry['name']} is outside the hub")
        for relative in entry.get("files") or {}:  # type: ignore[attr-defined]
            source = (snapshot / str(relative)).resolve(strict=True)
            target = Path(os.path.normpath(folder / str(relative)))
            if not (source.is_relative_to(hub) and target.is_relative_to(folder)):
                raise OSError(f"{entry['name']}: {relative} is outside the hub")
            target.parent.mkdir(parents=True, exist_ok=True)
            try:
                if not os.access(source, os.W_OK):
                    raise PermissionError("Windows would not delete a read-only link again")
                target.hardlink_to(source)
            except OSError:
                shutil.copyfile(source, target)

    @classmethod
    def ragon_args(
        cls,
        model_key: str,
        recipe: dict[str, Any],
        adapters: list[dict[str, object]],
        library: Path | None = None,
    ) -> list[str]:
        """The ragon-serve flags that serve the adapters: the library, `--lora-paths`, the gate's key.

        Args:
            model_key: The model being launched (its `lora` recipe names the limit).
            recipe: The model's launch overrides (`engine: ragon`).
            adapters: `launch_adapters()`'s answer.
            library: The start's library in the gate's own folder; None where the hub is it.

        Returns:
            list[str]: Nothing without adapters or without the feature; otherwise the library, the
            adapters given at start by their names in it (at most as many as the engine holds) and
            the engine's key, which guards only the load and unload routes.
        """
        lora = ModelMatrixRegistry.get_lora_recipe(model_key)
        if not adapters or lora is None or not cls.ragon_serves(recipe):
            return []
        loaded = int(lora.get("max_loaded_loras", DEFAULT_MAX_LOADED))
        at_start = ",".join(
            f"{entry['name']}={cls.library_name(entry)}" for entry in adapters[:loaded]
        )
        return [
            "--lora-library",
            CONTAINER_OWN_LIBRARY if library else ModelDownloader.CONTAINER_HF_HUB_DIR,
            "--lora-paths",
            at_start,
            "--api-key",
            cls.engine_key(),
        ]

    @classmethod
    def with_headroom(
        cls, recipe: dict[str, Any], adapters: list[dict[str, object]]
    ) -> dict[str, Any]:
        """The recipe with the container's headroom raised by the adapters the engine may hold.

        The GPU pool is inside the engine's memory fraction (it displaces KV cache); the loaded
        adapters sit in host memory, which on a GB10 is the same memory and the container's
        cgroup cap counts, so the cap grows by `max_loaded_loras` times the largest adapter.

        Args:
            recipe: The model's launch overrides.
            adapters: `launch_adapters()`'s answer.

        Returns:
            dict[str, Any]: A copy for the docker prefix; the recipe itself when nothing is served.
        """
        lora = recipe.get("lora")
        if not adapters or not isinstance(lora, dict):
            return recipe
        largest = max(cls.size(entry) for entry in adapters)
        extra = int(lora.get("max_loaded_loras", DEFAULT_MAX_LOADED)) * largest / GIB
        headroom = float(recipe.get("container_headroom_gb", 0.0)) + round(extra + 0.5)
        return {**recipe, "container_headroom_gb": headroom}

    @classmethod
    def size(cls, entry: dict[str, object]) -> int:
        """An adapter's bytes on disk.

        Args:
            entry: Its installed entry.

        Returns:
            int: The size of the files its manifest lists.
        """
        folder = AdapterInstaller.folder_of(entry)
        total = 0
        for relative in entry.get("files") or {}:  # type: ignore[attr-defined]
            try:
                total += (folder / str(relative)).stat().st_size
            except OSError:
                continue
        return total

    @classmethod
    def engine_key(cls) -> str:
        """The engine's API key, made once and kept 0600 in the gate's folder.

        Every launch line (and the drift check's rebuild of it) names the same one.

        Returns:
            str: The key.
        """
        path = cls.gate_dir() / KEY_FILE
        try:
            existing = path.read_text(encoding="utf-8").strip()
        except OSError:
            existing = ""
        if existing:
            return existing
        key = secrets.token_hex(24)
        path.parent.mkdir(parents=True, exist_ok=True)
        descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, FILE_MODE)
        with os.fdopen(descriptor, "w", encoding="utf-8") as handle:
            handle.write(key + "\n")
        return key

    @classmethod
    def prepare(
        cls, model_key: str, docker_image: str, gated: bool, engine: str | None = None
    ) -> bool | Path:
        """Before the engine starts: writes the runtime patches and the gate's list.

        Args:
            model_key: The model being launched.
            docker_image: The engine's image.
            gated: Whether the launch is behind the gate with no API key of the caller's; without
                that, nothing is served and the gate's list is removed.
            engine: The engine it is launched with; None is the model's default. Only a recipe
                with a `lora` key serves adapters (SGLang's), or a ragon-serve recipe listing the adapters feature.

        Returns:
            bool | Path: False when adapters were to be served and could not be prepared (the
            launch must then serve none); where the library is the gate's own, that folder, for
            the launch line; True otherwise.
        """
        adapters = cls.launch_adapters(model_key) if gated else []
        recipe = ModelMatrixRegistry.get_launch_overrides(model_key, engine)
        if adapters and cls.ragon_serves(recipe):
            # No patch of an image's Python: the engine serves adapters itself.
            library, locked, before = None, False, cls._list_stamp()
            try:
                # Nothing is cleared or published without the lock: what another start has just
                # published is its own.
                with cls._locked():
                    locked = True
                    library = cls._place_and_publish(model_key, adapters)
            except OSError as error:
                say(f"⚠️  Adapters are not served at this start: {error}.")
                # Without the lock, the list is cleared only if nobody has written it since this
                # start came: it is then an earlier one's, and would name adapters this engine lacks.
                if not locked and cls._list_stamp() == before:
                    cls.clear()
                return False
            say(
                f"🧩 Adapters served behind the gate: {', '.join(str(e['name']) for e in adapters)}"
            )
            return library or True
        lora = recipe.get("lora")
        if not adapters or not isinstance(lora, dict):
            cls.clear()
            return True
        # One file with the recipe's own patch and the adapters' (the launch mounts it).
        problem = SGLangRuntimePatcher.prepare(
            docker_image, SGLangRuntimePatcher.for_launch(recipe, lora=True)
        )
        if problem:
            say(f"⚠️  Adapters are not served at this start: {problem}.")
            cls.clear()
            return False
        cls.publish(ModelMatrixRegistry.resolve_hf_repo(model_key), adapters, lora)
        names = ", ".join(str(entry["name"]) for entry in adapters)
        say(f"🧩 Adapters served behind the gate: {names}")
        return True

    @classmethod
    def _place_and_publish(cls, model_key: str, adapters: list[dict[str, object]]) -> Path | None:
        """Makes the library ragon-serve reads and writes the gate's list. Under the lock only.

        Args:
            model_key: The model being launched.
            adapters: The adapters this start serves.

        Returns:
            Path | None: The library in the gate's own folder, or None where the hub is it.

        Raises:
            OSError: They cannot be served; no list is left, as the engine serves the base alone.
        """
        try:
            if cls._links_refused():
                return cls._fill_own_library(model_key, adapters)
            hub_key = cls.link_library(adapters)
            cls._publish_ragon(model_key, adapters, library_hub=hub_key)
        except OSError:
            cls.clear()
            raise
        return None

    @classmethod
    def _publish_ragon(
        cls,
        model_key: str,
        adapters: list[dict[str, object]],
        library: str | None = None,
        library_hub: str | None = None,
    ) -> None:
        """Writes the gate's list for ragon-serve."""
        lora = ModelMatrixRegistry.get_lora_recipe(model_key) or {}
        base_id = ModelMatrixRegistry.resolve_hf_repo(model_key)
        cls.publish(base_id, adapters, lora, ENGINE_RAGON, library, library_hub)

    @classmethod
    def publish(
        cls,
        base_id: str,
        adapters: list[dict[str, object]],
        lora: dict[str, Any],
        engine: str | None = None,
        library: str | None = None,
        library_hub: str | None = None,
    ) -> None:
        """Writes the verified list the gate loads from.

        Args:
            base_id: The served id of the base.
            adapters: The verified adapters.
            lora: The recipe's `lora` key.
            engine: `ragon` when ragon-serve serves them (its ids are not rewritten); None for SGLang.
            library: The folder of `adapter-library` this list's adapters are in, if not the hub.
            library_hub: The host hub returned when its library links were prepared.
        """
        record = {
            "base": base_id,
            **({LIBRARY_FIELD: library} if library else {}),
            **({ENGINE_FIELD: engine} if engine else {}),
            **({LIBRARY_HUB_FIELD: library_hub} if library_hub is not None else {}),
            "max_loaded": int(lora.get("max_loaded_loras", DEFAULT_MAX_LOADED)),
            "adapters": {
                str(entry["name"]): {
                    "path": cls.container_path(entry),
                    **({LIBRARY_NAME_FIELD: cls.library_name(entry)} if engine else {}),
                    "files": entry.get("files"),
                    **{
                        key: entry.get(key)
                        for key in ("version", "display_name", "description", "trust")
                    },
                }
                for entry in adapters
            },
        }
        cls._write(record)

    @classmethod
    def withdraw(cls, name: str) -> None:
        """Takes a removed adapter off the gate's list, so its next request is refused.

        Args:
            name: The adapter's name.
        """
        try:
            record = json.loads((cls.gate_dir() / LIST_FILE).read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return
        adapters = record.get("adapters") if isinstance(record, dict) else None
        if isinstance(adapters, dict) and adapters.pop(name, None) is not None:
            cls._write(record)

    @classmethod
    def _write(cls, record: dict[str, Any]) -> None:
        """Replaces the gate's list whole, 0600 from its first byte.

        Args:
            record: The list.
        """
        path = cls.gate_dir() / LIST_FILE
        path.parent.mkdir(parents=True, exist_ok=True)
        staging = path.with_name(f".{path.name}.{os.getpid()}.tmp")
        descriptor = os.open(staging, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, FILE_MODE)
        with os.fdopen(descriptor, "w", encoding="utf-8") as handle:
            json.dump(record, handle, indent=2, sort_keys=True)
        staging.replace(path)

    @classmethod
    def clear(cls) -> None:
        """Removes the gate's list: the server serves no adapters."""
        try:
            (cls.gate_dir() / LIST_FILE).unlink()
        except OSError:
            return

    @classmethod
    def gate_mounts(cls) -> list[str]:
        """The gate's extra mount while adapters are served: the hub cache, read-only.

        The gate hashes an adapter's files there before it loads one.

        Returns:
            list[str]: Volume options, or nothing.
        """
        if not (cls.gate_dir() / LIST_FILE).is_file():
            return []
        return [
            "-v",
            f"{ModelDownloader.get_hf_cache_dir()}:{ModelDownloader.CONTAINER_HF_HUB_DIR}:ro",
        ]
