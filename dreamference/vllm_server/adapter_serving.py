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

import hashlib
import json
import os
import re
import secrets
import shutil
from collections.abc import Callable, Collection, Iterator, Sequence
from contextlib import AbstractContextManager, contextmanager, suppress
from dataclasses import replace
from functools import partial
from pathlib import Path, PurePosixPath
from typing import IO, Any, ClassVar, Final

from dreamference.hardware.adapter_engine_rules import NO_DRAFTER, AdapterEngineRules
from dreamference.hardware.adapter_installer import AdapterInstaller
from dreamference.hardware.adapter_manifest import MANIFEST_FILE, SIGNATURE_FILE
from dreamference.hardware.adapter_store import TRUST_THIRD_PARTY, AdapterStore
from dreamference.hardware.adapter_verifier import AdapterVerifier
from dreamference.hardware.model_downloader import ModelDownloader
from dreamference.hardware.model_matrix_registry import (
    ENGINE_FEATURE_ADAPTERS,
    ENGINE_SGLANG,
    ModelMatrixRegistry,
)
from dreamference.link_or_copy import NO_SYMLINKS, hard_link_or_copy
from dreamference.vllm_server.adapter_generations import (
    HUB_LOCK,
    LIBRARY_DIR,
    LIBRARY_LOCK,
    AdapterGenerations,
)
from dreamference.vllm_server.adapter_intents import AdapterIntents
from dreamference.vllm_server.adapter_lists import (
    LIBRARY_FIELD,
    AdapterLists,
    Stamp,
)
from dreamference.vllm_server.adapter_start import AdapterStart
from dreamference.vllm_server.model_gate_adapters import (
    ENGINE_FIELD,
    ENGINE_RAGON,
    KEY_FILE,
    LIBRARY_NAME_FIELD,
    LIST_FILE,
)
from dreamference.vllm_server.ragon_serve_launch_builder import RagonServeLaunchBuilder
from dreamference.vllm_server.sglang_runtime_patcher import SGLangRuntimePatcher
from dreamference.vllm_server.unknown_list_error import UnknownListError

DEFAULT_MAX_LOADED: Final[int] = 8
FILE_MODE: Final[int] = 0o600
GIB: Final[float] = float(1024**3)
LIBRARY_PREFIX: Final[str] = "lora."
LIBRARY_HUB_FIELD: Final[str] = "library_hub"
LINKS_FILE: Final[str] = "library-links.json"
WINDOWS_OS: Final[str] = "nt"
# Where the hub cannot be the library: the gate's own (`adapter_generations.py`), in the container.
CONTAINER_OWN_LIBRARY: Final[str] = "/ragon-adapters"
# How long a start waits for another one's copies, for the hub's names, and for the list or the key.
LIBRARY_WAIT_S: Final[float] = 300.0
HUB_WAIT_S: Final[float] = 30.0
LIST_WAIT_S: Final[float] = 10.0
# How long a start waits for another one on its port.
START_WAIT_S: Final[float] = 10.0
STAYS: Final[str] = "⚠️  The adapter list of a start that broke off stays: {error}."
# What only a launch line with adapters has, on either engine.
ADAPTERS_FLAG: Final[str] = "--lora-paths"
# One word, as a header and a launch line carry it.
ENGINE_KEY: Final[re.Pattern[str]] = re.compile(r"[!-~]+")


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
    def list_path(cls, port: int) -> Path:
        """The list of the gate on a public port.

        Args:
            port: The model server's public port.

        Returns:
            Path: Its file, which need not exist.
        """
        return cls.gate_dir() / AdapterLists.name_for(port)

    @classmethod
    def for_launch(
        cls,
        model_key: str,
        port: int,
        answer: bool | AdapterStart,
        own_library: bool = True,
        drafts: bool = True,
    ) -> AdapterStart:
        """What a launch line gives its engine: for a start, exactly what it prepared.

        Args:
            model_key: The model being launched.
            port: The model server's public port.
            answer: `prepare()`'s for a start; True for a rebuild (the drift check), which takes
                what is installed and the library the gate's list names; False for no adapters.
            own_library: Whether the engine reads a library (ragon-serve); a rebuild for one that
                does not leaves the gate's list alone.
            drafts: Whether the engine is launched with a drafter; asked for a rebuild.

        Returns:
            AdapterStart: The adapters, their library and the engine's key.

        Raises:
            OSError: What the gate's list says cannot be told or must not be mounted, or the key
                is no longer the one the start prepared with.
        """
        if not isinstance(answer, AdapterStart):
            if not answer:
                return AdapterStart()
            library = cls.listed_library(port) if own_library else None
            engine = ENGINE_RAGON if own_library else ENGINE_SGLANG
            return AdapterStart(tuple(cls._adapters_for(model_key, engine, drafts)), library)
        if answer.adapters and cls._read_key() != answer.key:
            # The gate reads the file at every request and would send the engine another key.
            raise OSError(f"{cls.gate_dir() / KEY_FILE} changed while the adapters were prepared")
        return answer

    @classmethod
    def launch_adapters(
        cls, model_key: str, engine: str | None = None, drafts: bool = True
    ) -> list[dict[str, object]]:
        """The installed adapters a launch of a model serves: those that pass every check.

        Args:
            model_key: The model being launched.
            engine: The engine it is launched with; None is the one that serves its adapters by
                default.
            drafts: Whether it is launched with a drafter; what an adapter has for one is then
                checked too.

        Returns:
            list[dict[str, object]]: Their installed entries, by name; empty when the model's
            recipe serves no adapters or none is installed for it.
        """
        if ModelMatrixRegistry.get_lora_recipe(model_key) is None:
            return []
        base = AdapterVerifier.base_for(model_key)
        if base is None:
            return []
        chosen_engine = AdapterEngineRules.engine_for(model_key, engine)
        if chosen_engine is not None:
            base["engine"] = chosen_engine
        if not drafts:
            base["drafter"] = NO_DRAFTER
        try:
            installed = AdapterStore.read()
        except ValueError as error:
            say(f"⚠️  No adapter is served: {error}")
            return []
        chosen = []
        for name, entry in sorted(installed.items()):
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
    def _adapters_for(
        cls, model_key: str, engine: str | None, drafts: bool
    ) -> list[dict[str, object]]:
        """`launch_adapters()` for a launch, told only what is not as by default.

        Args:
            model_key: The model being launched.
            engine: The engine it is launched with; None is the model's default.
            drafts: Whether it is launched with a drafter.

        Returns:
            list[dict[str, object]]: `launch_adapters()`'s answer.
        """
        named = None if engine == AdapterEngineRules.engine_for(model_key) else engine
        if not drafts:
            return cls.launch_adapters(model_key, named, drafts=False)
        return cls.launch_adapters(model_key, named) if named else cls.launch_adapters(model_key)

    @classmethod
    def problem(cls, entry: dict[str, object], base: dict[str, str]) -> str | None:
        """An installed adapter's check, remembered while everything it reads is as it was.

        Args:
            entry: Its installed entry.
            base: The base being launched, with the `engine` that will load it, and its `drafter`
                where there will be none.

        Returns:
            str | None: Why it is not served, or None.
        """
        inputs = cls._inputs(entry)
        if inputs is None:  # Never answered from memory: what was read once may not be there now.
            return AdapterInstaller.verify(entry, base)
        pin, trust = entry.get("manifest_sha256"), entry.get("trust")
        served = (base["repo"], base["revision"], base.get("engine"), base.get("drafter"))
        key = (entry.get("name"), pin, trust, *served, inputs)
        if key not in cls.checked:
            found = AdapterInstaller.verify(entry, base)
            if cls._inputs(entry) != inputs:
                return found or "its files changed while they were checked"
            cls.checked[key] = found
        return cls.checked[key]

    @classmethod
    def _inputs(cls, entry: dict[str, object]) -> tuple[object, ...] | None:
        """What an adapter's check reads, as it is now.

        The manifest and the signature are read whole, the large files opened: a file that may no
        longer be read has the size and the times it had.

        Args:
            entry: Its installed entry.

        Returns:
            tuple[object, ...] | None: None when one of the files cannot be read.
        """
        folder = AdapterInstaller.folder_of(entry)
        signed = entry.get("trust") != TRUST_THIRD_PARTY
        found: list[object] = []
        try:
            for name in (MANIFEST_FILE, SIGNATURE_FILE) if signed else (MANIFEST_FILE,):
                found.append(hashlib.sha256((folder / name).read_bytes()).hexdigest())
            for relative in sorted(entry.get("files") or {}):  # type: ignore[call-overload]
                with (folder / relative).open("rb") as handle:
                    now = os.fstat(handle.fileno())
                found.append((relative, now.st_ino, now.st_size, now.st_mtime_ns, now.st_ctime_ns))
        except OSError:
            return None
        return tuple(found)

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
    def server_args(
        cls, recipe: dict[str, Any], adapters: Sequence[dict[str, object]], key: str | None = None
    ) -> list[str]:
        """The SGLang flags that serve the adapters, from the recipe's `lora` key.

        Args:
            recipe: The model's launch overrides.
            adapters: `launch_adapters()`'s answer.
            key: The key the start prepared with; None takes the machine's.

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
            key or cls.engine_key(),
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
    def link_library(
        cls, adapters: list[dict[str, object]], in_use: frozenset[str] | None = frozenset()
    ) -> str | None:
        """Links each adapter's snapshot into the hub under its library name.

        ragon-serve takes one name per adapter and loads only what resolves inside
        `--lora-library`. A snapshot sits two folders down and its files link to `blobs` beside
        them, so the library has to be the hub and each adapter needs a name at its top. The links
        are relative, so they resolve in the container as they do here. Only links on record as made
        here are removed, replaced or served from, and of those only what no peer reads is changed.
        A link without a record is somebody else's, also when it leads where this start wants it:
        the user's, another home's, or one of a version that kept no record. It stays as it is.
        Under the hub's lock only.

        Args:
            adapters: The adapters this start serves.
            in_use: The names other gates or starts may read; None when any may be.

        Returns:
            str | None: The host hub where these aliases were prepared; None when a name is taken
            by something that has to stay. The hub is then not this start's library.

        Raises:
            OSError: A link or the ownership record cannot be used, or a snapshot is outside the
                hub the container sees.
        """
        planned = cls._planned_links(adapters)
        hub = ModelDownloader.get_hf_cache_dir().resolve()
        hub_key = str(hub)
        records = cls._read_links()
        owned = records[hub_key] if hub_key in records else cls._listed_links(hub_key)
        kept, others = cls._sweep_library(hub, planned, owned, in_use)
        records[hub_key] = {**others, **kept}
        cls._write_links(records)
        missing = {name: target for name, target in planned.items() if name not in kept}
        if any(os.path.lexists(hub / name) for name in missing):
            return None
        for name, target in missing.items():
            records[hub_key][name] = target
            cls._write_links(records)
            try:
                (hub / name).symlink_to(target, target_is_directory=True)
            except BaseException as error:
                records[hub_key].pop(name, None)
                with suppress(OSError):
                    cls._write_links(records)
                if isinstance(error, FileExistsError):
                    return None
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
        cls,
        hub: Path,
        planned: dict[str, str],
        owned: dict[str, str],
        in_use: frozenset[str] | None,
    ) -> tuple[dict[str, str], dict[str, str]]:
        """Unlinks the owned symlinks in `hub` that are stale and that no peer reads.

        Args:
            hub: The hub.
            planned: The links this start needs.
            owned: The links on record as made here.
            in_use: The names other gates or starts may read; None when any may be.

        Returns:
            tuple[dict[str, str], dict[str, str]]: The owned links that are already right, and the
            owned ones that stay for a peer.
        """
        kept: dict[str, str] = {}
        others: dict[str, str] = {}
        for existing in hub.glob(f"{LIBRARY_PREFIX}*"):
            if not existing.is_symlink():
                continue
            try:
                target = str(existing.readlink())
            except OSError:
                continue
            if target != owned.get(existing.name):
                continue
            read = in_use is None or existing.name in in_use
            if target == planned.get(existing.name):
                kept[existing.name] = target
            elif read and not AdapterGenerations.missing(existing):
                others[existing.name] = target
            else:
                existing.unlink()
        return kept, others

    @classmethod
    def _names_in_use(cls) -> frozenset[str] | None:
        """The names in the hub that an engine may be reading, which a start must leave to it.

        The list of the start's own port counts too: the engine it names runs until this start
        takes the port, and runs on when this start breaks off before that. The list from before
        the ports does not: nothing removes it after an update, and the version that wrote it let
        every start replace the names.

        Returns:
            frozenset[str] | None: The names the gates' lists give out; None, for all of them,
            while another start runs or a list cannot be read.
        """
        if AdapterGenerations.starting(cls.gate_dir()):
            return None
        try:
            lists = AdapterLists.every(cls.gate_dir())
        except UnknownListError:
            return None
        before_the_ports = cls.gate_dir() / LIST_FILE
        return frozenset(
            str(item[LIBRARY_NAME_FIELD])
            for path, record in lists.items()
            if path != before_the_ports and LIBRARY_FIELD not in record
            for item in record["adapters"].values()
            if isinstance(item, dict) and item.get(LIBRARY_NAME_FIELD)
        )

    @classmethod
    def _listed_links(cls, hub_key: str) -> dict[str, str]:
        """Reads the aliases the gates' lists name, of those lists only that identify this hub."""
        try:
            lists = AdapterLists.every(cls.gate_dir()).values()
        except UnknownListError:
            return {}
        mount = f"{ModelDownloader.CONTAINER_HF_HUB_DIR}/"
        links: dict[str, str] = {}
        for record in lists:
            if record.get(LIBRARY_HUB_FIELD) != hub_key:
                continue
            for entry in record["adapters"].values():
                if not isinstance(entry, dict) or not entry.get(LIBRARY_NAME_FIELD):
                    continue
                path = str(entry.get("path"))
                if path.startswith(mount):
                    target = cls._link_target(path.removeprefix(mount))
                    links[str(entry[LIBRARY_NAME_FIELD])] = target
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
    def listed_library(cls, port: int) -> Path | None:
        """The library in the gate's own folder that its list names, if it names one.

        Args:
            port: The model server's public port. A gate from before the lists had ports has no
                list of its own; the old one counts then.

        Returns:
            Path | None: The folder; None without a list and where the hub is the library, as
            everywhere but on Windows without the right to make symbolic links.

        Raises:
            OSError: The list cannot be read, or what it names is not a library of this gate.
        """
        record = AdapterLists.read(cls.list_path(port))
        if record is None:
            record = AdapterLists.read(cls.gate_dir() / LIST_FILE)
        if record is None or LIBRARY_FIELD not in record:
            return None
        folder = cls.gate_dir() / LIBRARY_DIR / record[LIBRARY_FIELD]
        AdapterGenerations.check(cls.gate_dir(), folder)
        return folder

    @classmethod
    def served_by(cls, command: list[str]) -> bool:
        """Whether a launch line gives its engine adapters; the gate in front does as it says."""
        return ADAPTERS_FLAG in command

    @classmethod
    def library_mounts(cls, library: Path | None) -> list[str]:
        """The engine's extra mount: a library of the gate's own, read-only.

        Args:
            library: The start's library, or None where the hub is it.

        Returns:
            list[str]: The mount and the label that names it, or nothing.

        Raises:
            OSError: The folder is not a library of this gate.
        """
        if library is None:
            return []
        return AdapterGenerations.mount(cls.gate_dir(), library, CONTAINER_OWN_LIBRARY)

    @classmethod
    def _locked(cls, wait_s: float) -> AbstractContextManager[None]:
        """Holds this gate's library lock: one start at a time fills a library or sweeps."""
        return AdapterGenerations.held(
            cls.gate_dir() / LIBRARY_LOCK,
            wait_s,
            lambda: say("⏳ Another start is preparing its adapters; waiting for it."),
        )

    @classmethod
    def _list_locked(cls, path: Path) -> AbstractContextManager[None]:
        """Holds the lock of one gate's list, for one look at it and one change."""
        return AdapterGenerations.held(path.with_name(f"{path.name}.lock"), LIST_WAIT_S)

    @classmethod
    def sweep_libraries(cls, keep: object = None) -> None:
        """Removes the libraries no start, no container and no gate's list uses.

        Called once the old engine is gone. It never waits: while another start holds the lock, and
        for a folder that cannot be removed, the next start sweeps. While a list cannot be read,
        nothing is removed.

        Args:
            keep: `prepare()`'s answer for this start; its library stays too.
        """
        own = keep.library if isinstance(keep, AdapterStart) else None
        root = cls.gate_dir() / LIBRARY_DIR
        if AdapterGenerations.missing(root):
            return
        try:
            with AdapterGenerations.held(cls.gate_dir() / LIBRARY_LOCK, 0):
                lists = AdapterLists.every(cls.gate_dir()).values()
                named = [
                    root / record[LIBRARY_FIELD] for record in lists if LIBRARY_FIELD in record
                ]
                AdapterGenerations.sweep(cls.gate_dir(), (*named, own))
        except UnknownListError as error:
            say(f"⚠️  Adapter libraries of earlier starts stay: {error}.")
        except OSError:
            return

    @classmethod
    def release(cls, prepared: object) -> None:
        """Ends this start's hold on what it serves: its container is there, or never will be.

        Args:
            prepared: `prepare()`'s answer.
        """
        if isinstance(prepared, AdapterStart):
            AdapterGenerations.release(prepared.lease)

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
        probe = hub / f".{LIBRARY_DIR}.{secrets.token_hex(8)}"
        try:
            probe.symlink_to(LIBRARY_DIR)
        except OSError as error:
            if getattr(error, "winerror", None) in NO_SYMLINKS:
                return True
            raise
        probe.unlink()
        return False

    @classmethod
    def _fill_own_library(cls, model_key: str, adapters: list[dict[str, object]]) -> AdapterStart:
        """Makes a new library in the gate's own folder; the hub is only read.

        Every start has a folder of its own, filled beside its name and renamed when whole, so a
        published library is never touched: a start that fails or dies leaves it complete.

        Args:
            model_key: The model being launched.
            adapters: The adapters this start serves.

        Returns:
            AdapterStart: The adapters, the library and the list for the gate, which names it.

        Raises:
            OSError: They cannot be served; this library is not left.
        """
        root = AdapterGenerations.own_folder(cls.gate_dir(), LIBRARY_DIR)
        token = secrets.token_hex(8)
        unfinished, folder = root / f".{token}.part", root / token
        # Refused: the name is another start's.
        lease = AdapterGenerations.lease(cls.gate_dir(), token)
        made = None  # Only what this start made is removed again.
        try:
            unfinished.mkdir(parents=True)
            made = unfinished
            for entry in adapters:
                cls._copy_files(entry, unfinished / cls.library_name(entry))
            unfinished.replace(folder)
            made = folder
            record = cls._ragon_record(model_key, adapters, token)
        except BaseException:
            if made is not None:
                shutil.rmtree(made, ignore_errors=True)
            AdapterGenerations.release(lease)
            raise
        return AdapterStart(tuple(adapters), folder, record=record, lease=lease)

    @classmethod
    def _copy_files(cls, entry: dict[str, object], folder: Path) -> None:
        """Puts the files of an adapter's list into a new folder: hard links, or else copies.

        Args:
            entry: Its installed entry.
            folder: The adapter's folder in the gate's own library.

        Raises:
            OSError: A file is missing, cannot be copied, or is not one of the hub's; or none is
                named, and an empty folder is no adapter.
        """
        hub = ModelDownloader.get_hf_cache_dir().resolve()
        snapshot = AdapterInstaller.folder_of(entry)
        if not snapshot.resolve().is_relative_to(hub):
            raise OSError(f"{entry['name']} is outside the hub")
        files = entry.get("files")
        if not isinstance(files, dict) or not files:
            raise OSError(f"{entry['name']} names no files")
        for relative in files:
            source = (snapshot / str(relative)).resolve(strict=True)
            target = Path(os.path.normpath(folder / str(relative)))
            if not (source.is_relative_to(hub) and target.is_relative_to(folder)):
                raise OSError(f"{entry['name']}: {relative} is outside the hub")
            target.parent.mkdir(parents=True, exist_ok=True)
            hard_link_or_copy(target, source)

    @classmethod
    def ragon_args(
        cls,
        model_key: str,
        recipe: dict[str, Any],
        adapters: Sequence[dict[str, object]],
        library: Path | None = None,
        key: str | None = None,
    ) -> list[str]:
        """The ragon-serve flags that serve the adapters: the library, `--lora-paths`, the gate's key.

        Args:
            model_key: The model being launched (its `lora` recipe names the limit).
            recipe: The model's launch overrides (`engine: ragon`).
            adapters: `launch_adapters()`'s answer.
            library: The start's library in the gate's own folder; None where the hub is it.
            key: The key the start prepared with; None takes the machine's.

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
            key or cls.engine_key(),
        ]

    @classmethod
    def with_headroom(
        cls, recipe: dict[str, Any], adapters: Sequence[dict[str, object]]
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

        Every start on this machine, on either engine, and every gate use the same one: the first
        start makes it under the key's lock, the others wait for that and read it.

        Returns:
            str: The key.

        Raises:
            OSError: There may be one that cannot be read. A new one in its place would shut the
                gates out of the engines that run with it.
        """
        key = cls._read_key()
        if key is not None:
            return key
        path = cls.gate_dir() / KEY_FILE
        with AdapterGenerations.held(path.with_name(f"{KEY_FILE}.lock"), LIST_WAIT_S):
            key = cls._read_key()  # Another start may have made it while this one waited.
            if key is None:
                key = secrets.token_hex(24)
                cls._write_whole(path, f"{key}\n")
        return key

    @classmethod
    def _read_key(cls) -> str | None:
        """The engine's key as its file has it.

        Returns:
            str | None: None when there is no file yet, or an empty one, which no engine was
            started with.

        Raises:
            OSError: The file cannot be read, or what it holds is not a key.
        """
        path = cls.gate_dir() / KEY_FILE
        try:
            key = path.read_text(encoding="utf-8").strip()
        except FileNotFoundError as error:
            if path.is_symlink():
                raise OSError(f"{path} leads to nothing") from error
            return None
        except ValueError as error:
            raise OSError(f"{path} cannot be read ({error})") from error
        if not key:
            return None
        if ENGINE_KEY.fullmatch(key) is None:
            raise OSError(f"{path} does not hold a key")
        return key

    @classmethod
    def prepare(
        cls,
        model_key: str,
        docker_image: str,
        gated: bool,
        engine: str | None = None,
        *,
        port: int,
        drafts: bool = True,
    ) -> AdapterStart:
        """Before the engine starts: writes the runtime patches and makes the adapters' library.

        The engine that runs on the port goes on as it is: its gate's list and its names in the hub
        change only once this start has taken the port (`confirm()`), which it may never do.

        Args:
            model_key: The model being launched.
            docker_image: The engine's image.
            gated: Whether the launch is behind the gate with no API key of the caller's; without
                that, nothing is served.
            engine: The engine it is launched with; None is the model's default. Only a recipe
                with a `lora` key serves adapters (SGLang's), or a ragon-serve recipe listing the adapters feature.
            port: The model server's public port: whose list this start will write or withdraw.
            drafts: Whether it is launched with a drafter.

        Returns:
            AdapterStart: What the launch line, the gate's list and the library's hold are made
            from; `refused` when adapters were to be served and could not be prepared.
        """
        own = cls.list_path(port)
        before = AdapterLists.stamp(own)  # A list that is written later is another start's.
        adapters = cls._adapters_for(model_key, engine, drafts) if gated else []
        recipe = ModelMatrixRegistry.get_launch_overrides(model_key, engine)
        ragon = cls.ragon_serves(recipe)
        if not adapters or not (ragon or isinstance(recipe.get("lora"), dict)):
            return AdapterStart(found=before)
        try:
            AdapterLists.read(own)  # Not known: refused before anything is made for this start.
            if ragon:
                # No patch of an image's Python: the engine serves adapters itself.
                with cls._locked(LIBRARY_WAIT_S):
                    key = cls.engine_key()
                    start = cls._place(model_key, adapters)
            else:
                cls._patch_image(docker_image, recipe)
                key = cls.engine_key()
                base_id = ModelMatrixRegistry.resolve_hf_repo(model_key)
                record = cls._list_record(base_id, adapters, recipe["lora"])
                start = AdapterStart(tuple(adapters), record=record)
        except OSError as error:
            say(f"⚠️  Adapters are not served at this start: {error}.")
            # A refused list read also rules out withdrawing that list during this start.
            unknown = isinstance(error, UnknownListError)
            return AdapterStart(refused=True, found=None if unknown else before)
        say(f"🧩 Adapters served behind the gate: {', '.join(str(e['name']) for e in adapters)}")
        return replace(start, key=key, found=before)

    @classmethod
    def _patch_image(cls, docker_image: str, recipe: dict[str, Any]) -> None:
        """Writes one file with the recipe's own patch and the adapters' (the launch mounts it).

        Args:
            docker_image: The engine's image.
            recipe: The model's launch overrides.

        Raises:
            OSError: It cannot be prepared.
        """
        patches = SGLangRuntimePatcher.for_launch(recipe, lora=True)
        problem = SGLangRuntimePatcher.prepare(docker_image, patches)
        if problem is not None:
            raise OSError(problem)

    @classmethod
    def _place(cls, model_key: str, adapters: list[dict[str, object]]) -> AdapterStart:
        """Makes the library ragon-serve reads, and the list for the gate. Under the lock only.

        Args:
            model_key: The model being launched.
            adapters: The adapters this start serves.

        Returns:
            AdapterStart: The adapters, their library and the list, which is not yet written.

        Raises:
            OSError: They cannot be served.
        """
        if cls._links_refused() or (hub_key := cls._linked_in_hub(adapters)) is None:
            return cls._fill_own_library(model_key, adapters)
        # Until its engine runs, no other start may take away the names this one was given.
        lease = AdapterGenerations.lease(cls.gate_dir(), secrets.token_hex(8))
        try:
            record = cls._ragon_record(model_key, adapters, library_hub=hub_key)
        except BaseException:
            AdapterGenerations.release(lease)
            raise
        return AdapterStart(tuple(adapters), record=record, lease=lease)

    @classmethod
    def _linked_in_hub(cls, adapters: list[dict[str, object]]) -> str | None:
        """`link_library()` under the hub's lock, which every gate that uses this hub takes."""
        lock = ModelDownloader.get_hf_cache_dir().joinpath(*HUB_LOCK)
        with AdapterGenerations.held(lock, HUB_WAIT_S):
            return cls.link_library(adapters, cls._names_in_use())

    @classmethod
    def _ragon_record(
        cls,
        model_key: str,
        adapters: list[dict[str, object]],
        library: str | None = None,
        library_hub: str | None = None,
    ) -> dict[str, Any]:
        """Makes the gate's list for ragon-serve; nothing is written."""
        lora = ModelMatrixRegistry.get_lora_recipe(model_key) or {}
        base_id = ModelMatrixRegistry.resolve_hf_repo(model_key)
        place = {LIBRARY_FIELD: library, LIBRARY_HUB_FIELD: library_hub}
        return cls._list_record(base_id, adapters, lora, ENGINE_RAGON, place)

    @classmethod
    def publish(
        cls,
        base_id: str,
        adapters: list[dict[str, object]],
        lora: dict[str, Any],
        engine: str | None = None,
        place: dict[str, str | None] | None = None,
        *,
        port: int,
    ) -> dict[str, Any]:
        """Writes the verified list the gate loads from, whatever start's was there.

        A start does not: it writes its list in `confirm()`, once the port is its own.

        Args:
            base_id: The served id of the base.
            adapters: The verified adapters.
            lora: The recipe's `lora` key.
            engine: As in `_list_record()`.
            place: As in `_list_record()`.
            port: The gate's public port, which names its list.

        Returns:
            dict[str, Any]: The list.

        Raises:
            OSError: It cannot be written, or there is one that cannot be read, which stays.
        """
        record = cls._list_record(base_id, adapters, lora, engine, place)
        path = cls.list_path(port)
        with cls._list_locked(path):
            AdapterLists.read(path)
            cls._write(path, record)
        return record

    @classmethod
    def _list_record(
        cls,
        base_id: str,
        adapters: list[dict[str, object]],
        lora: dict[str, Any],
        engine: str | None = None,
        place: dict[str, str | None] | None = None,
    ) -> dict[str, Any]:
        """Makes the list the gate loads from; nothing is written.

        Args:
            base_id: The served id of the base.
            adapters: The verified adapters.
            lora: The recipe's `lora` key.
            engine: `ragon` when ragon-serve serves them (its ids are not rewritten); None for SGLang.
            place: Where ragon-serve finds them: `library`, the folder of `adapter-library`, or
                `library_hub`, the host hub `link_library()` returned.

        Returns:
            dict[str, Any]: The list.
        """
        return {
            "base": base_id,
            **{key: value for key, value in (place or {}).items() if value},
            **({ENGINE_FIELD: engine} if engine else {}),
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

    @classmethod
    @contextmanager
    def starting(cls, port: int, runs: Callable[[], bool | None]) -> Iterator[IO[str]]:
        """Holds the port for one start, from before it changes a file until it is over.

        A second start on the port waits a little and then ends, before it has changed anything:
        the patched files, the libraries, the list and the engine are never of two starts. What a
        start that broke off left is settled first. No other lock may be held when this is entered.

        Args:
            port: The gate's public port.
            runs: As in `settle()`.

        Yields:
            IO[str]: The start file, locked, for `with_port()`.

        Raises:
            SystemExit: Another start runs on this port, or the file cannot be locked: also a start
                without adapters might then change what another one is using.
        """
        path = cls.list_path(port)
        another = f"Another start is running on port {port}"
        try:
            held = AdapterIntents.hold(
                path, START_WAIT_S, lambda: say(f"⏳ {another}. Waiting for it to end.")
            )
        except BlockingIOError:
            raise SystemExit(
                f"❌ {another}. This one ended before it changed anything on that port.\n"
                "   Run it again once the other start has ended."
            ) from None
        except OSError as error:
            raise SystemExit(
                f"❌ The start file of port {port} cannot be locked: {AdapterIntents.path_for(path)}"
                f" ({error}).\n   This start ended before it changed anything on that port, for"
                " another one may be running there. The engine was not replaced.\n"
                "   Make sure that you can write to that file and its folder, then run it again."
            ) from error
        try:
            cls._settle_held(path, held, runs)
            yield held
        finally:
            cls._leave_port(path, held)

    @classmethod
    def _leave_port(cls, path: Path, held: IO[str]) -> None:
        """Ends a start's hold. What it could not settle stays on record for the next command."""
        try:
            with cls._list_locked(path):
                if not AdapterIntents.names_any(held):
                    AdapterIntents.remove(held)
        except OSError:
            pass  # An unlocked file that names no list keeps nobody away.
        finally:
            held.close()

    @staticmethod
    def with_port(prepared: AdapterStart, held: IO[str] | None) -> AdapterStart:
        """Hands a start the port it holds, for `announce()`.

        Args:
            prepared: `prepare()`'s answer. Anything else is given back as it is.
            held: `starting()`'s answer.

        Returns:
            AdapterStart: The answer to go on with.
        """
        return replace(prepared, held=held) if isinstance(prepared, AdapterStart) else prepared

    @classmethod
    def announce(cls, prepared: bool | AdapterStart, port: int) -> bool | AdapterStart:
        """Puts on record that this start takes the port, before it removes the engine there.

        From here until `conclude()` the gate's list is in question: whoever comes after a start that
        broke off looks for its engine (`settle()`). Without a list, and none to write, there is
        nothing to record.

        Args:
            prepared: `prepare()`'s answer, `with_port()`.
            port: The gate's public port.

        Returns:
            bool | AdapterStart: The answer to go on with: `prepared` with the intent, or a refused
            one without adapters when the list's lock cannot be taken.

        Raises:
            SystemExit: The list found on the port cannot be put on record. The old engine is not
                removed: a start cut off after that would leave its list with nobody to withdraw it.
        """
        if not isinstance(prepared, AdapterStart) or (
            prepared.record is None and prepared.found is None
        ):
            return prepared
        path = cls.list_path(port)
        try:
            if (held := prepared.held) is None:
                raise OSError(f"{AdapterIntents.path_for(path)} cannot be locked")
            with cls._list_locked(path):
                AdapterIntents.note(held, prepared.found)
            return replace(prepared, intent=held)
        except OSError as error:
            problem = error
        intent = None
        if prepared.found is not None:
            # The intent has a lock of its own: a refused list lock must not leave the list to nobody.
            try:
                if held is None:
                    raise problem
                AdapterIntents.note(held, prepared.found)
                intent = held
            except OSError as error:
                raise SystemExit(
                    "❌ The engine was not replaced: the adapter list of an earlier start cannot "
                    f"be put on record: {error}."
                ) from error
        if prepared.record is None:
            # It writes no list, and it withdraws the one it found.
            return replace(prepared, intent=intent)
        say(f"⚠️  Adapters are not served at this start: {problem}.")
        AdapterGenerations.release(prepared.lease)
        return AdapterStart(refused=True, found=prepared.found, intent=intent)

    @classmethod
    def conclude(cls, answer: object, port: int) -> None:
        """Ends what `announce()` began: the list has its engine, or it is withdrawn.

        Args:
            answer: The start's latest answer.
            port: The gate's public port.
        """
        if not isinstance(answer, AdapterStart) or answer.intent is None:
            return
        # Failed: the next command on this port asks for the engine and ends it.
        with suppress(OSError), cls._list_locked(cls.list_path(port)):
            AdapterIntents.clear(answer.intent)

    @classmethod
    def settle(cls, port: int, exists: Callable[[], bool | None]) -> None:
        """Withdraws the list of a start that broke off, if its engine is gone.

        Every stop and removal asks this first, and every start once it has the port (`starting()`),
        while the engine is as the start left it. A list is withdrawn only when it is one of those
        in question and Docker says that no engine of the port exists. Nothing is asked when no start
        broke off, nor while it still runs.

        Args:
            port: The gate's public port.
            exists: Whether the port's engine exists; None when that cannot be told, and all stays
                as it is until the next command.
        """
        path = cls.list_path(port)
        if AdapterGenerations.missing(AdapterIntents.path_for(path)):
            return
        try:
            with cls._list_locked(path):
                left = cls._left_text(path)
            if left is None:
                return
            present = exists() if left.strip() else True
            if present is None:
                return
            with cls._list_locked(path):
                # Another start may have come while docker was asked.
                if cls._left_text(path) == left:
                    cls._settle_left(path, present)
        except OSError as error:
            say(STAYS.format(error=error))

    @classmethod
    def _settle_held(cls, path: Path, held: IO[str], runs: Callable[[], bool | None]) -> None:
        """What `settle()` does, by the start that has the port now; the file stays its own."""
        try:
            if not AdapterIntents.names_any(held) or (running := runs()) is None:
                return
            with cls._list_locked(path):
                if not running:
                    cls._remove_list(path, AdapterIntents.stamps(held))
                AdapterIntents.clear(held)
        except OSError as error:
            say(STAYS.format(error=error))

    @classmethod
    def _settle_left(cls, path: Path, present: bool) -> None:
        """Ends what a start that broke off left on record, and its list if no engine has it."""
        intent = AdapterIntents.left(path)
        if intent is None:
            return
        with intent:
            if not present:
                cls._remove_list(path, AdapterIntents.stamps(intent))
            AdapterIntents.remove(intent)

    @staticmethod
    def _left_text(path: Path) -> str | None:
        """What a start that broke off left on record about a list; None when there is nothing."""
        intent = AdapterIntents.left(path)
        if intent is None:
            return None
        with intent:
            return AdapterIntents.text(intent)

    @classmethod
    def confirm(cls, prepared: bool | AdapterStart, port: int) -> bool | AdapterStart:
        """Has the gate's list say what this start's engine is given, now that the port is its own.

        Only here does a start change the list, once the engine that was served by it is gone. What
        another start wrote there meanwhile goes too: its engine is gone as well. An adapter that
        was removed meanwhile stays off. A list that cannot be written, or read, would leave the
        gate without one or with another engine's, so the base is then served alone.

        Args:
            prepared: `announce()`'s answer.
            port: The gate's public port.

        Returns:
            bool | AdapterStart: The answer to launch with: `prepared` with the stamp of the list written, or a
            refused one without adapters.
        """
        if not isinstance(prepared, AdapterStart):
            return prepared
        path = cls.list_path(port)
        if prepared.record is None:
            cls._withdraw_list(path, prepared)
            return prepared
        try:
            with cls._list_locked(path):
                AdapterLists.read(path)
                installed = AdapterStore.read()
                kept = {
                    name: item
                    for name, item in prepared.record["adapters"].items()
                    if name in installed
                }
                intent = prepared.intent
                cls._write(
                    path,
                    {**prepared.record, "adapters": kept},
                    # On record first: a start cut off right after has a list that is known as its.
                    None if intent is None else lambda own: AdapterIntents.note(intent, own),
                )
                return replace(prepared, found=AdapterLists.stamp(path))
        except (OSError, ValueError) as error:
            say(f"⚠️  Adapters are not served at this start: {error}.")
            if isinstance(error, UnknownListError):
                # A list that could not be read is kept for the next start, so it is not in question.
                cls.conclude(prepared, port)
            else:
                cls._withdraw_list(path, prepared)
        # The library made for them is nobody's now.
        AdapterGenerations.release(prepared.lease)
        cls.sweep_libraries()
        return AdapterStart(refused=True, intent=prepared.intent)

    @classmethod
    def unserve(cls, answer: object, port: int) -> bool:
        """Removes the list of a start whose engine did not come, or came without adapters.

        Args:
            answer: `confirm()`'s answer, or `prepare()`'s when the start did not get that far: the
                list is then the one of the engine it removed. A list written since then stays.
            port: The gate's public port.

        Returns:
            bool: False when it could not be told or removed.
        """
        if not isinstance(answer, AdapterStart):
            return True
        return cls._withdraw_list(cls.list_path(port), answer)

    @classmethod
    def withdraw(cls, name: str) -> None:
        """Takes a removed adapter off every gate's list, so its next request is refused.

        Args:
            name: The adapter's name.

        Raises:
            OSError: A list cannot be read or changed; it may still name the adapter.
        """
        for path in AdapterLists.every(cls.gate_dir()):
            with cls._list_locked(path):
                before = AdapterLists.stamp(path)
                record = AdapterLists.read(path)
                if record is not None and record["adapters"].pop(name, None) is not None:
                    cls._write(path, record, partial(AdapterIntents.rewritten, path, before))

    @classmethod
    def _write(
        cls,
        path: Path,
        record: dict[str, Any],
        placing: Callable[[Stamp | None], None] | None = None,
    ) -> None:
        """Replaces a gate's list whole.

        Args:
            path: The list's file.
            record: The list.
            placing: As in `_write_whole()`.
        """
        cls._write_whole(path, json.dumps(record, indent=2, sort_keys=True), placing)

    @classmethod
    def _write_whole(
        cls, path: Path, text: str, placing: Callable[[Stamp | None], None] | None = None
    ) -> None:
        """Puts a file of the gate in place in one step, 0600 from its first byte.

        Args:
            path: The file.
            text: What it holds.
            placing: Given the stamp the file will have, just before it is put in place; the step
                changes only its name. What this raises keeps the file away.
        """
        path.parent.mkdir(parents=True, exist_ok=True)
        staging = path.with_name(f".{path.name}.{secrets.token_hex(8)}.tmp")
        # Refused: whatever has that name is not this call's, and stays.
        descriptor = os.open(staging, os.O_WRONLY | os.O_CREAT | os.O_EXCL, FILE_MODE)
        try:
            with os.fdopen(descriptor, "w", encoding="utf-8") as handle:
                handle.write(text)
            if placing is not None:
                placing(AdapterLists.stamp(staging))
            staging.replace(path)
        except BaseException:
            with suppress(OSError):
                staging.unlink(missing_ok=True)
            raise

    @classmethod
    def _withdraw_list(cls, path: Path, start: AdapterStart) -> bool:
        """Removes the list this start found or wrote: its port has no engine with adapters.

        Only once the port is this start's. A list written since then is another start's and stays.
        One that cannot be read or removed stays too; this start's gate is told not to read it
        (`ModelGate.start`).

        Args:
            path: The list of this start's gate.
            start: Whose list it has to be: the one with the stamp in `found`, or one on record in
                its intent, which also has the list that was put in place as the start was cut off.

        Returns:
            bool: False when it could not be told or removed.
        """
        if start.found is None and start.intent is None:
            return True
        try:
            with cls._list_locked(path):
                stamps = AdapterIntents.stamps(start.intent)
                cls._remove_list(path, stamps if start.found is None else stamps | {start.found})
        except OSError as error:
            say(f"⚠️  The adapter list of an earlier start stays, unread by the gate: {error}.")
            return False
        return True

    @staticmethod
    def _remove_list(path: Path, stamps: Collection[Stamp]) -> None:
        """Removes a list that has one of these stamps. Under its lock only.

        Args:
            path: The list.
            stamps: Those of the lists that have no engine.

        Raises:
            OSError: It cannot be read or removed, and stays.
        """
        if AdapterLists.stamp(path) in stamps and AdapterLists.read(path) is not None:
            path.unlink()

    @classmethod
    def gate_mounts(cls, served: bool | None = None) -> list[str]:
        """The gate's extra mount while adapters are served: the hub cache, read-only.

        The gate hashes an adapter's files there before it loads one.

        Args:
            served: Whether the engine was given adapters; None, for a gate from before the lists
                had ports, asks the old list.

        Returns:
            list[str]: Volume options, or nothing.

        Raises:
            OSError: It is asked of the old list, which cannot be read.
        """
        if served is None:
            served = AdapterLists.read(cls.gate_dir() / LIST_FILE) is not None
        if not served:
            return []
        return [
            "-v",
            f"{ModelDownloader.get_hf_cache_dir()}:{ModelDownloader.CONTAINER_HF_HUB_DIR}:ro",
        ]
