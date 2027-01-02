"""Admin runner handlers for binary updates, rolling updates, node power and service restarts."""

from __future__ import annotations

import contextlib
import filecmp
import hashlib
import http.client
import json
import os
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from collections.abc import Callable, Iterator, Mapping, Sequence
from http import HTTPStatus
from pathlib import Path
from typing import Any, ClassVar, Final

from dreamference import __version__
from dreamference.admin.jobs import OPEN_STATES, AdminJobs
from dreamference.admin.root_ticket import RootTicket
from dreamference.admin.root_ticket_error import RootTicketError
from dreamference.admin.update_generations import CODES, MANUAL, VERB, UpdateGenerations
from dreamference.config.file_lock import FileLock
from dreamference.node.node_api_route import NodeApiRoute
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_reboot_record import NodeRebootRecord
from dreamference.node.node_settings import NodeSettings
from dreamference.release_signature import TRANSITION, WINDOWS_OS, ReleaseSignature

Handler = Callable[[Mapping[str, Any]], dict[str, Any]]
ReleaseChecker = Callable[[str], dict[str, Any]]
UpdateRunner = Callable[[str], tuple[bool, str]]
ServiceRestarter = Callable[[str], tuple[bool, str]]
PowerCaller = Callable[[str, list[str], str], tuple[bool, str]]
RemoteNodeCaller = Callable[[str, str, dict[str, Any]], dict[str, Any]]

UPDATE_CHECK: Final[str] = "update.check"
UPDATE_RUN: Final[str] = "update.run"
UPDATE_RESTART: Final[str] = "update.restart"
UPDATE_ROLL: Final[str] = "update.roll"
UPDATE_ROLLBACK: Final[str] = "update.rollback"
UPDATE_FULL: Final[str] = "update.full"
NODE_REBOOT: Final[str] = "node.reboot"
NODE_SHUTDOWN: Final[str] = "node.shutdown"
SERVICES_RESTART: Final[str] = "services.restart"

NODE_LIST_NAME: Final[str] = "node.list"
NODE_SERVICES_LIST: Final[str] = "node.services"
DEFAULT_RELEASE_REPO: Final[str] = "dreamference/ragon"
GITHUB_RELEASES_API: Final[str] = "https://api.github.com/repos"
GITHUB_RELEASES_WEB: Final[str] = "https://github.com"
STABLE_RELEASE_TAG = re.compile(r"v(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2,3}")
RELEASE_METADATA_LIMIT: Final[int] = 64 * 1024
RELEASE_REDIRECTS: Final[frozenset[int]] = frozenset({301, 302, 303, 307, 308})
ADMIN_STATE_REL: Final[str] = ".local/share/dreamference/admin"
UPDATE_STATUS_FILE: Final[str] = "update-status.json"
UPDATE_ROLL_FILE: Final[str] = "update-roll.json"
UPDATE_PREV_FILE: Final[str] = "update-previous.json"
# Written before an update touches the installed programs and removed once it has returned: found at
# the next start, it names an update that was cut off (a forced reboot, a stopped job).
UPDATE_PENDING_FILE: Final[str] = "update-pending.json"
# Not "run the update again": `ragon update` replaces `ragon` first and then calls itself current,
# whatever the programs beside it are.
UPDATE_LOST_DETAIL: Final[str] = (
    "The update was cut off and the copies it kept cannot be found, so it cannot be undone."
    " Install Ragon again on this node."
)
# While the update stays pending: the installers remove its mark (install.sh).
UPDATE_COPY_GONE: Final[str] = (
    " A program that was kept to go back to is gone. Install Ragon again on this node with its"
    " installer; updates work again after that."
)
UPDATE_LOCK_FILE: Final[str] = ".update.lock"
INSTALL_LOCK_FILE: Final[str] = ".install.lock"
ROLLBACK_SUFFIX: Final[str] = ".rollback"
KEPT_SUFFIX: Final[str] = ".keep"
WINDOWS: Final[str] = "nt"
# How `ragon update` starts a warning, with or without the emoji selector after it.
WARNING_SIGN: Final[str] = "\N{WARNING SIGN}"
# The programs `ragon update` replaces beside `ragon`: a rollback that restored only `ragon` would leave
# these on the newer release (the bundled Codex host in particular is version-locked to the launcher).
SIBLING_BINARIES: Final[tuple[str, ...]] = (
    "codex-code-mode-host",
    "ragon-delegate",
    "ragon-automations",
    "ragon-automation-run-one",
    "ragon-search",
    "ragon-fetch",
    "ragon-code",
    "ragon-docs",
    "ragon-signal",
    "ragon-node-monitor",
    "ragon-rescue",
    "ragon-primary-watchdog",
    "ragon-name",
    "ragon-glm53-pair",
    "ragon-profile",
)
# A remote update runs as an Operation (HTTP 202); it is polled to a terminal state.
OPERATION_POLL_S: Final[float] = 2.0
OPERATION_TIMEOUT_S: Final[float] = 1800.0
OPERATION_DONE: Final[frozenset[str]] = frozenset({"succeeded", "done"})
OPERATION_FAILED: Final[frozenset[str]] = frozenset(
    {"failed", "cancelled", "cancelling", "interrupted"}
)
# The advisor's program must be of the same release as `ragon`: a rollback to a release that had none
# removes it.
ADVISOR_PROGRAM: Final[str] = "ragon-glm53-pair"
SUMS_ASSET: Final[str] = "SHA256SUMS"
SIG_ASSET: Final[str] = "SHA256SUMS.sig"
HTTP_TIMEOUT_S: Final[int] = 20
# Allow slow bundle downloads while leaving time for recovery before the remote poll expires.
CLI_TIMEOUT_S: Final[int] = 20 * 60
PRIVATE_DIR_MODE: Final[int] = 0o700
PRIVATE_FILE_MODE: Final[int] = 0o600
EXEC_FILE_MODE: Final[int] = 0o755

SERVER_RESTART_GROUP: Final[str] = "server"
BRIDGES_RESTART_GROUP: Final[str] = "bridges"
MODEL_SERVER_SERVICE: Final[str] = "model-server"

SERVICE_UNITS: Final[dict[str, str | None]] = {
    "web": "ragon-web.service",
    "monitor": "ragon-node-monitor.service",
    "chat": "ragon-chat.service",
    "automations": "ragon-automations.service",
    MODEL_SERVER_SERVICE: None,
}
RESTART_GROUP_UNITS: Final[dict[str, tuple[str, ...]]] = {
    "web": ("ragon-web.service",),
    BRIDGES_RESTART_GROUP: ("ragon-chat.service",),
}
RESTART_GROUPS: Final[tuple[str, ...]] = (SERVER_RESTART_GROUP, "web", BRIDGES_RESTART_GROUP)
NO_CHAT_SERVICE: Final[str] = "No Matrix, Telegram or Discord service is set up on this node."
# Signal's service is the system's and runs a copy of its own, which only root can replace.
SIGNAL_REFRESH: Final[str] = (
    "Signal runs a copy of its own: after an update, `ragon signal setup --refresh` on this node"
    " renews it (it asks for sudo)."
)
# The units that run an installed program: one that started before an undo runs the newer release.
PROGRAM_UNITS: Final[tuple[str, ...]] = (
    "ragon-web.service",
    "ragon-app-server.service",
    "ragon-chat.service",
    "ragon-automations.service",
    "ragon-node-monitor.service",
)
UNIT_STARTED: Final[str] = "ExecMainStartTimestampMonotonic"
UNIT_ACTIVE: Final[str] = "active"
UNIT_INACTIVE: Final[str] = "inactive"
UNIT_NOT_FOUND: Final[str] = "not-found"
# systemd calls a simple service started at its fork: it is up when the same process still runs then.
UNIT_SETTLE_S: Final[float] = 3.0
LINUX: Final[str] = "linux"
MICROSECONDS: Final[int] = 1_000_000


class _NoReleaseRedirect(urllib.request.HTTPRedirectHandler):
    """Expose the response from /releases/latest without visiting its Location."""

    def redirect_request(self, *_args: object, **_kwargs: object) -> None:
        return None


def _release_metadata(url: str, *, optional: bool = False) -> bytes | None:
    try:
        with urllib.request.urlopen(url, timeout=HTTP_TIMEOUT_S) as response:
            data = response.read(RELEASE_METADATA_LIMIT + 1)
    except urllib.error.HTTPError as error:
        with error:
            if optional and error.code == HTTPStatus.NOT_FOUND:
                return None
        raise
    if len(data) > RELEASE_METADATA_LIMIT:
        raise ValueError("the release metadata is too large")
    return data


def _stage_release_metadata(
    bundle: Path, download: str, names: tuple[str, ...], *, optional: bool = False
) -> None:
    for name in names:
        data = _release_metadata(download + name, optional=optional)
        if data is not None:
            (bundle / name).write_bytes(data)


def _verify_public_release(sums: bytes, signature: bytes, download: str, names: set[str]) -> None:
    with tempfile.TemporaryDirectory(prefix="ragon-release-check-") as work:
        bundle = Path(work)
        (bundle / SUMS_ASSET).write_bytes(sums)
        (bundle / SIG_ASSET).write_bytes(signature)
        use_digest = os.name == WINDOWS_OS
        transition = (TRANSITION, f"{TRANSITION}.sig")
        if names.intersection(transition):
            _stage_release_metadata(bundle, download, transition)
        if use_digest:
            _stage_release_metadata(
                bundle, download, ("SHA256SUMS.digest", "SHA256SUMS.digest.sig"), optional=True
            )
        ReleaseSignature.verified_manifest(bundle, use_digest=use_digest)


def _fetch_public_release(repo: str) -> dict[str, Any]:
    root = f"{GITHUB_RELEASES_WEB}/{repo}/releases"
    tag_prefix = f"{root}/tag/"
    location = ""
    opener = urllib.request.build_opener(_NoReleaseRedirect())
    try:
        with opener.open(f"{root}/latest", timeout=HTTP_TIMEOUT_S):
            pass
    except urllib.error.HTTPError as redirect:
        with redirect:
            locations = redirect.headers.get_all("Location") or []
            if redirect.code in RELEASE_REDIRECTS and len(locations) == 1:
                location = locations[0]
    tag = location.removeprefix(tag_prefix)
    if tag == location or not STABLE_RELEASE_TAG.fullmatch(tag):
        raise ValueError("the public release page did not return the expected redirect")
    download = f"{root}/download/{tag}/"
    sums = _release_metadata(download + SUMS_ASSET)
    signature = _release_metadata(download + SIG_ASSET)
    if not sums or not signature:
        raise ValueError("the release has no signed sums")
    names = set(re.findall(rb"^[a-fA-F0-9]{64} [ *]([a-zA-Z0-9][a-zA-Z0-9._+-]*)$", sums, re.M))
    files = {name.decode("ascii") for name in names}
    _verify_public_release(sums, signature, download, files)
    wheels = {name for name in files if name.startswith("dreamference-") and name.endswith(".whl")}
    prefix = f"dreamference-{tag[1:]}-"
    if len(wheels) != 1 or not next(iter(wheels)).startswith(prefix):
        raise ValueError(f"the signed sums do not name release {tag}")
    return {
        "tag_name": tag,
        "assets": [{"name": name} for name in sorted(files | {SUMS_ASSET, SIG_ASSET})],
    }


class AdminUpdatePowerActions:
    """Structured local handlers for `update.*`, `node.reboot`, `node.shutdown` and `services.restart`."""

    RELEASE_CHECK: ClassVar[ReleaseChecker | None] = None
    UPDATE_RUNNER: ClassVar[UpdateRunner | None] = None
    SERVICE_RESTART: ClassVar[ServiceRestarter | None] = None
    POWER_CALL: ClassVar[PowerCaller | None] = None
    REMOTE_NODE_CALL: ClassVar[RemoteNodeCaller | None] = None
    OPERATION_POLL_S: ClassVar[float] = OPERATION_POLL_S
    OPERATION_TIMEOUT_S: ClassVar[float] = OPERATION_TIMEOUT_S

    @classmethod
    def runner_handlers(cls) -> dict[str, Handler]:
        """Catalogue action IDs handled by this module."""
        return {
            UPDATE_CHECK: cls.update_check,
            UPDATE_RUN: cls.update_run,
            UPDATE_RESTART: cls.update_restart,
            UPDATE_ROLL: cls.update_roll,
            UPDATE_ROLLBACK: cls.update_rollback,
            UPDATE_FULL: cls.update_full,
            NODE_REBOOT: cls.node_reboot,
            NODE_SHUTDOWN: cls.node_shutdown,
            SERVICES_RESTART: cls.services_restart,
        }

    @staticmethod
    def _refused(message: str, code: str = "inputs") -> dict[str, Any]:
        from dreamference.admin.runner import AdminRunner

        return AdminRunner._refused(message, refused=code)

    @staticmethod
    def _ragon_executable() -> str:
        from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

        return CodexBrandedBuilder.executable_path()

    @staticmethod
    def _admin_state_dir() -> Path:
        return Path.home() / ADMIN_STATE_REL

    @classmethod
    def _write_state_json(cls, filename: str, payload: Mapping[str, Any]) -> None:
        parent = cls._admin_state_dir()
        parent.mkdir(parents=True, exist_ok=True, mode=PRIVATE_DIR_MODE)
        path = parent / filename
        tmp = parent / f".{filename}.{os.getpid()}.tmp"
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, PRIVATE_FILE_MODE)
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as handle:
                handle.write(json.dumps(dict(payload), indent=2) + "\n")
                handle.flush()
                os.fsync(handle.fileno())
            tmp.replace(path)
        except Exception:
            with contextlib.suppress(OSError):
                tmp.unlink()
            raise

    @classmethod
    def _read_state_json(cls, filename: str) -> dict[str, Any]:
        path = cls._admin_state_dir() / filename
        if not path.is_file():
            return {}
        try:
            parsed = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return {}
        return parsed if isinstance(parsed, dict) else {}

    @classmethod
    def _installed_version(cls) -> str:
        binary = cls._ragon_executable()
        if not Path(binary).is_file():
            return str(__version__)
        with contextlib.suppress(OSError, subprocess.SubprocessError):
            proc = subprocess.run(
                [binary, "--version"],
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=5,
                check=False,
            )
            tokens = proc.stdout.strip().split() if proc.returncode == 0 else []
            if tokens:
                return tokens[-1].lstrip("v")
        return str(__version__)

    @classmethod
    def _fetch_latest_release(cls, repo: str) -> dict[str, Any]:
        if cls.RELEASE_CHECK is not None:
            return cls.RELEASE_CHECK(repo)
        override = os.environ.get("RAGON_RELEASE_API")
        token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN")
        if not (override or token) and repo == DEFAULT_RELEASE_REPO:
            try:
                return _fetch_public_release(repo)
            except (OSError, ValueError, subprocess.SubprocessError) as error:
                reason = (
                    str(error)
                    if type(error) is ValueError
                    else "the release metadata could not be read"
                )
                raise ValueError(
                    f"Release check refused because {reason}, so check the connection or set GH_TOKEN and retry."
                ) from None
        api = f"{override.rstrip('/')}/repos" if override else GITHUB_RELEASES_API
        url = f"{api}/{repo}/releases/latest"
        headers = {
            "Accept": "application/vnd.github+json",
            "User-Agent": "dreamference-ragon-admin",
        }
        authenticated = bool(token and not override)
        if authenticated:
            headers["Authorization"] = f"Bearer {token}"
        req = urllib.request.Request(url, headers=headers, method="GET")
        try:
            # API redirects must never forward an explicit token to another host.
            fetch = (
                urllib.request.build_opener(_NoReleaseRedirect()).open
                if authenticated
                else urllib.request.urlopen
            )
            with fetch(req, timeout=HTTP_TIMEOUT_S) as resp:
                parsed = json.loads(resp.read().decode("utf-8", errors="replace"))
        except urllib.error.HTTPError as exc:
            raise ValueError(f"Release check failed (HTTP {exc.code}).") from None
        except (OSError, ValueError):
            raise ValueError("Could not reach the release feed.") from None
        if not isinstance(parsed, dict):
            raise ValueError("Release feed returned an unexpected payload.")
        return parsed

    @classmethod
    def update_check(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`update.check`: compares installed version against the latest signed release."""
        del inputs
        repo = (
            os.environ.get("RAGON_RELEASE_REPO", DEFAULT_RELEASE_REPO).strip()
            or DEFAULT_RELEASE_REPO
        )
        installed = cls._installed_version()
        try:
            release = cls._fetch_latest_release(repo)
        except ValueError as err:
            return cls._refused(str(err), code="unavailable")
        tag = str(release.get("tag_name") or "").strip().lstrip("v")
        if not tag:
            return cls._refused("Release feed named no release tag.", code="unavailable")
        raw_assets = release.get("assets")
        asset_names = (
            {str(item.get("name") or "") for item in raw_assets if isinstance(item, Mapping)}
            if isinstance(raw_assets, list)
            else set()
        )
        signed = SUMS_ASSET in asset_names and SIG_ASSET in asset_names
        update_available = tag != re.sub(r"\+g[0-9a-f]{12}$", "", installed)
        node_id = NodeIdentity.read() or "local"
        row = {
            "id": node_id,
            "node": node_id,
            "installedVersion": installed,
            "latestVersion": tag,
            "updateAvailable": update_available,
            "signed": signed,
        }
        summary = (
            f"Release {tag} available (installed {installed})."
            if update_available
            else f"Up to date on {installed}."
        )
        return {
            "ok": True,
            "summary": summary,
            "fields": {
                "installedVersion": installed,
                "latestVersion": tag,
                "updateAvailable": update_available,
                "signed": signed,
                "items": [row],
            },
        }

    @classmethod
    def _stash_current_binary(cls, binary_path: Path, version: str) -> str | None:
        if not binary_path.is_file():
            return None
        backup_path = binary_path.with_name(f".{binary_path.name}{ROLLBACK_SUFFIX}")
        staging = backup_path.with_name(f"{backup_path.name}.{os.getpid()}.tmp")
        version_file = binary_path.parent.parent / "VERSION"
        version_text = None
        try:
            if not version_file.is_symlink() and version_file.is_file():
                version_text = version_file.read_text(encoding="utf-8")
            shutil.copy2(binary_path, staging)
            staging.replace(backup_path)
        except (OSError, UnicodeError):
            with contextlib.suppress(OSError):
                staging.unlink()
            return None
        siblings = cls._stash_siblings(binary_path)
        if any(n not in siblings and binary_path.with_name(n).is_file() for n in SIBLING_BINARIES):
            return None
        with contextlib.suppress(OSError):
            cls._write_state_json(
                UPDATE_PREV_FILE,
                {
                    "previousVersion": version,
                    "binaryPath": str(binary_path),
                    "backupPath": str(backup_path),
                    "siblings": siblings,
                    "versionText": version_text,
                    "at": int(time.time()),
                },
            )
            return str(backup_path)
        return None

    @classmethod
    def _stash_siblings(cls, binary_path: Path) -> dict[str, str]:
        """Copy each program installed beside `ragon` to its `.rollback`; the map of name to backup path."""
        stashed: dict[str, str] = {}
        for name in SIBLING_BINARIES:
            source = binary_path.with_name(name)
            if not source.is_file():
                continue
            backup = source.with_name(f".{name}{ROLLBACK_SUFFIX}")
            staging = backup.with_name(f"{backup.name}.{os.getpid()}.tmp")
            try:
                shutil.copy2(source, staging)
                staging.replace(backup)
            except OSError:
                with contextlib.suppress(OSError):
                    staging.unlink()
                continue
            stashed[name] = str(backup)
        return stashed

    @staticmethod
    def _installed_digests(target: Path) -> dict[str, str]:
        """Identify the launcher and every installed sibling, including optional programs."""
        digests = {}
        for path in (target, *(target.with_name(name) for name in SIBLING_BINARIES)):
            try:
                with path.open("rb") as program:
                    digests[path.name] = hashlib.file_digest(program, "sha256").hexdigest()
            except FileNotFoundError:
                if path == target:
                    raise
        return digests

    @classmethod
    def _restore_siblings(cls, prev: Mapping[str, Any], target: Path) -> list[str]:
        """Put the stashed sibling programs back; the names that could not be restored."""
        failed: list[str] = []
        siblings = prev.get("siblings")
        if not isinstance(siblings, dict):
            return failed
        if ADVISOR_PROGRAM not in siblings:
            try:
                target.with_name(ADVISOR_PROGRAM).unlink(missing_ok=True)
            except OSError:
                failed.append(ADVISOR_PROGRAM)
        for name, backup_path in siblings.items():
            backup = Path(str(backup_path))
            if name not in SIBLING_BINARIES or not backup.is_file():
                failed.append(str(name))
                continue
            dest = target.with_name(str(name))
            tmp = dest.with_name(f".{dest.name}.restore.{os.getpid()}.tmp")
            try:
                shutil.copy2(backup, tmp)
                tmp.chmod(EXEC_FILE_MODE)
                tmp.replace(dest)
            except OSError:
                with contextlib.suppress(OSError):
                    tmp.unlink()
                failed.append(str(name))
        return failed

    @staticmethod
    def _backup_files(record: Mapping[str, Any]) -> list[Path]:
        """The backups a rollback record names: `ragon` first, then the programs beside it."""
        siblings = record.get("siblings")
        named = [
            record.get("backupPath"),
            *(siblings.values() if isinstance(siblings, dict) else ()),
        ]
        return [Path(str(name)) for name in named if name]

    @classmethod
    def _set_aside_backup(cls, prior: Mapping[str, Any]) -> bool:
        """Moves the recorded rollback backups aside while an update may replace them."""
        if not prior.get("backupPath") or not Path(str(prior["backupPath"])).is_file():
            return False
        try:
            for backup in cls._backup_files(prior):
                if backup.is_file():
                    backup.replace(backup.with_name(backup.name + KEPT_SUFFIX))
        except OSError:
            return False
        return True

    @classmethod
    def _settle_aside_backup(cls, prior: Mapping[str, Any], *, keep_new: bool) -> None:
        """An update that changed nothing leaves the older release as the rollback target."""
        pairs = [(b, b.with_name(b.name + KEPT_SUFFIX)) for b in cls._backup_files(prior)]
        pairs = [(backup, kept) for backup, kept in pairs if kept.is_file()]
        if not pairs:
            return
        with contextlib.suppress(OSError):
            if keep_new and pairs[0][0].is_file():
                for _, kept in pairs:
                    kept.unlink()
                return
            for backup, kept in pairs:
                kept.replace(backup)
            cls._write_state_json(UPDATE_PREV_FILE, prior)

    # ---- an update that was cut off (RQ-30.2) ----------------------------------------------

    @classmethod
    @contextlib.contextmanager
    def _update_lock(cls) -> Iterator[int | None]:
        """Holds this node's update lock; yields its descriptor, or None while another holds it.

        `ragon update` inherits the descriptor, so the lock stays held for as long as it runs,
        whatever happens to this process.
        """
        folder = cls._admin_state_dir()
        folder.mkdir(parents=True, exist_ok=True, mode=PRIVATE_DIR_MODE)
        fd = os.open(folder / UPDATE_LOCK_FILE, os.O_RDWR | os.O_CREAT, PRIVATE_FILE_MODE)
        with os.fdopen(fd, "r+") as handle:
            try:
                FileLock.lock(handle, wait=False)
            except BlockingIOError:
                yield None
                return
            try:
                yield handle.fileno()
            finally:
                FileLock.unlock(handle)

    @classmethod
    def undo_cut_off_update(cls) -> str | None:
        """Undoes an update a restart of the node cut off; called when a service of it starts.

        Returns:
            Optional[str]: What was done, for the caller's log; None when there was nothing to do
                or an update runs now.
        """
        if not (cls._admin_state_dir() / UPDATE_PENDING_FILE).is_file():
            return None
        with cls._update_lock() as held:
            done = None if held is None else cls._undo_locked(restart=True)
            return None if done is None else str(done["summary"])

    @classmethod
    def _undo_locked(cls, *, restart: bool, failure: str = "") -> dict[str, Any] | None:
        """Puts the kept programs back after a failed or cut-off update; call it under the lock.

        Args:
            restart: Restart every program unit that runs. Else only those that started since the
                update began, which may run the new program.
            failure: What the update said when it failed; empty for one that was cut off.

        Returns:
            Optional[Dict[str, Any]]: None without a mark. Else an answer: `ok` is false when the
                programs were not put back (the mark stays while a later try can still do it),
                `fields.changed` says whether they were.
        """
        marker = cls._admin_state_dir() / UPDATE_PENDING_FILE
        # Where whole versions are kept, their record finishes a cut-off update; the copies stay as they are.
        if not marker.is_file() or UpdateGenerations.offer() is not None:
            return None
        pending = cls._read_state_json(UPDATE_PENDING_FILE)
        prior = pending.get("prior")
        kept = cls._read_state_json(UPDATE_PREV_FILE)
        version = str(pending.get("version") or "")
        ok, changed = True, False
        retry = False
        detail = failure or "The update was cut off before it changed anything."
        if not pending or (
            pending.get("installing") is True
            and not (pending.get("stashed") is True and cls._names_a_copy(kept))
        ):
            ok = False
            detail = UPDATE_LOST_DETAIL
        elif pending.get("installing") is True and cls._programs_differ(kept):
            answer = cls._local_rollback(record_status=False)
            if answer["ok"] is not True:
                ok, retry = False, True
                changed = answer.get("fields", {}).get("changed") is True
                reason = failure or "The update was cut off."
                detail = f"{reason} The update is not undone yet. {answer['summary']}{cls._way_out(kept)}"
            else:
                changed = True
                reason = (
                    f"{failure} The update was undone"
                    if failure
                    else "The update was cut off and undone"
                )
                detail = f"{reason}: the installed programs are back on {version}."
                outstanding = cls._restart_program_units(
                    PROGRAM_UNITS if restart else cls._units_started_since(pending.get("at")),
                    Path(str(kept["binaryPath"])),
                )
                if outstanding:
                    units = " ".join(outstanding)
                    detail += (
                        f" Could not verify these units on the restored programs: {units}."
                        f" Run `systemctl --user restart {units}`."
                    )
        if ok:
            if pending.get("installing") is True:
                # Once the programs match, a restart must only settle the older backups.
                cls._write_state_json(UPDATE_PENDING_FILE, {**pending, "installing": False})
            cls._settle_aside_backup(prior if isinstance(prior, dict) else {}, keep_new=False)
        installed = version if ok else cls._installed_version()
        cls._write_state_json(
            UPDATE_STATUS_FILE,
            {
                "ok": False,
                "state": "failed",
                "detail": detail,
                "previousVersion": version,
                "version": installed,
                "at": int(time.time()),
            },
        )
        if retry:
            return {
                **cls._refused(detail, code="unavailable"),
                "fields": {"version": installed, "changed": changed},
            }
        marker.unlink(missing_ok=True)
        return {"ok": ok, "summary": detail, "fields": {"version": installed, "changed": changed}}

    @classmethod
    def _way_out(cls, kept: Mapping[str, Any]) -> str:
        """What to do when a kept program is gone, so that no later try can undo the update."""
        return "" if all(copy.is_file() for copy in cls._backup_files(kept)) else UPDATE_COPY_GONE

    @staticmethod
    def _names_a_copy(kept: Mapping[str, Any]) -> bool:
        """Whether the kept record says which program was copied where; a lost record does not."""
        return all(
            isinstance(path, str) and Path(path).name
            for path in (kept.get("binaryPath"), kept.get("backupPath"))
        )

    @staticmethod
    def _programs_differ(kept: Mapping[str, Any]) -> bool:
        """Whether an installed program is not the one kept before the update."""
        target = Path(str(kept.get("binaryPath") or ""))
        siblings = kept.get("siblings")
        named = {target.name: kept.get("backupPath")}
        named.update(siblings if isinstance(siblings, dict) else {})
        try:
            version_text = kept.get("versionText")
            if isinstance(version_text, str):
                version_file = target.parent.parent / "VERSION"
                if (
                    version_file.is_symlink()
                    or version_file.read_text(encoding="utf-8") != version_text
                ):
                    return True
            return any(
                not filecmp.cmp(target.with_name(str(name)), str(backup), shallow=False)
                for name, backup in named.items()
            )
        except (OSError, UnicodeError):
            return True

    @classmethod
    def _units_started_since(cls, since: object) -> list[str]:
        """The program units whose program started at `since` (Unix time) or later."""
        if not isinstance(since, int):
            return []
        try:
            said = subprocess.run(
                ["systemctl", "--user", "show", f"--property=Id,{UNIT_STARTED}", *PROGRAM_UNITS],
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=30,
                check=False,
            ).stdout
        except (OSError, subprocess.SubprocessError):
            return []
        boot = time.time() - time.monotonic()  # systemd counts from there
        found = []
        for block in said.split("\n\n"):
            fields = dict(line.partition("=")[::2] for line in block.splitlines())
            at = fields.get(UNIT_STARTED, "")
            if at.isdecimal() and int(at) and boot + int(at) / MICROSECONDS >= since:
                found.append(fields.get("Id", ""))
        return [unit for unit in PROGRAM_UNITS if unit in found]

    @staticmethod
    def _program_unit_state(unit: str) -> dict[str, str]:
        result = subprocess.run(
            ["systemctl", "--user", "show", "--property=LoadState,ActiveState,MainPID", unit],
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
        return dict(line.partition("=")[::2] for line in result.stdout.splitlines())

    @classmethod
    def _restart_program_units(cls, units: Sequence[str], launcher: Path) -> list[str]:
        """Restarts running units and returns the ones whose restored program cannot be verified."""
        if cls.SERVICE_RESTART is not None:
            return [unit for unit in units if not cls.SERVICE_RESTART(unit)[0]]
        if sys.platform != LINUX:
            return []
        restarted: dict[str, str] = {}
        for unit in units:
            try:
                before = cls._program_unit_state(unit)
                if (
                    before.get("LoadState") == UNIT_NOT_FOUND
                    or before.get("ActiveState") == UNIT_INACTIVE
                ):
                    continue
                subprocess.run(
                    ["systemctl", "--user", "try-restart", unit],
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    timeout=30,
                    check=False,
                )
                restarted[unit] = cls._program_unit_state(unit).get("MainPID", "")
            except (OSError, subprocess.SubprocessError):
                restarted[unit] = ""
        if any(restarted.values()):
            time.sleep(UNIT_SETTLE_S)
        return [
            unit for unit, pid in restarted.items() if not cls._unit_stays_up(unit, pid, launcher)
        ]

    @classmethod
    def _unit_stays_up(cls, unit: str, pid: str, launcher: Path) -> bool:
        """Whether the unit is still active as that process, and the process runs its program."""
        if not (pid.isascii() and pid.isdecimal() and int(pid) > 0):
            return False
        program = launcher
        if unit in ("ragon-automations.service", "ragon-node-monitor.service"):
            program = launcher.with_name(unit.removesuffix(".service"))
        try:
            state = cls._program_unit_state(unit)
            return (
                state.get("ActiveState") == UNIT_ACTIVE
                and state.get("MainPID") == pid
                and filecmp.cmp(f"/proc/{pid}/exe", program, shallow=False)
            )
        except (OSError, subprocess.SubprocessError):
            return False

    @classmethod
    def _invoke_ragon_update(cls, binary: str, lock: int | None = None) -> tuple[bool, str]:
        if cls.UPDATE_RUNNER is not None:
            return cls.UPDATE_RUNNER(binary)
        try:
            proc = subprocess.run(
                [binary, "update"],
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=CLI_TIMEOUT_S,
                check=False,
                pass_fds=() if lock is None or os.name == WINDOWS else (lock,),
            )
        except OSError:
            return False, "Ragon binary is unavailable on this node."
        except subprocess.SubprocessError:
            return False, "Ragon update timed out."
        combined = f"{proc.stdout}\n{proc.stderr}".strip()
        lines = [line.strip() for line in combined.splitlines() if line.strip()]
        # The last line says how it ended. The warnings before it are in no other answer.
        warnings = [line for line in lines[:-1] if line.startswith(WARNING_SIGN)]
        summary = " ".join(dict.fromkeys([*warnings, *lines[-1:]]))
        if not summary:
            summary = "Updated." if proc.returncode == 0 else "Update failed."
        return proc.returncode == 0, summary

    @classmethod
    def update_run(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`update.run`: runs `ragon update` locally and records status for dashboard alerts."""
        del inputs
        with cls._update_lock() as held:
            if held is None:
                return cls._refused("An update is running on this node.", code="busy")
            undone = cls._undo_locked(restart=False)
            if undone is not None and undone["ok"] is not True:
                return undone
            return cls._update_locked(held)

    @classmethod
    def _update_locked(cls, lock: int) -> dict[str, Any]:
        binary = cls._ragon_executable()
        prev_ver = cls._installed_version()
        if UpdateGenerations.offer() is not None:
            # `ragon update` keeps the previous version itself, so nothing is copied here.
            ok, summary = cls._invoke_ragon_update(binary, lock)
            return cls._updated(ok, summary, prev_ver)
        prior = cls._read_state_json(UPDATE_PREV_FILE)
        pending: dict[str, Any] = {"version": prev_ver, "prior": prior, "at": int(time.time())}
        try:
            cls._write_state_json(UPDATE_PENDING_FILE, pending)
            cls._set_aside_backup(prior)
            stashed = cls._stash_current_binary(Path(binary), prev_ver) is not None
            if not stashed and Path(binary).is_file():
                cls._settle_aside_backup(prior, keep_new=False)
                (cls._admin_state_dir() / UPDATE_PENDING_FILE).unlink(missing_ok=True)
                return cls._refused(
                    "The installed version could not be kept (is the disk full?),"
                    " so an update that is cut off could not be undone. Nothing was changed."
                )
            cls._write_state_json(
                UPDATE_PENDING_FILE, {**pending, "installing": True, "stashed": stashed}
            )
        except OSError:
            return cls._refused("Could not write the update's record; nothing was changed.")
        ok, summary = cls._invoke_ragon_update(binary, lock)
        if not ok and stashed:
            undone = cls._undo_locked(restart=False, failure=summary)
            if undone is not None:
                return {
                    **undone,
                    "ok": False,
                    "fields": {
                        "previousVersion": prev_ver,
                        "version": undone["fields"]["version"],
                        "changed": undone["ok"] is not True,
                        "restartNeeded": [],
                    },
                }
        (cls._admin_state_dir() / UPDATE_PENDING_FILE).unlink(missing_ok=True)
        answer = cls._updated(ok, summary, prev_ver)
        if stashed and answer["fields"]["changed"]:
            with contextlib.suppress(OSError):
                kept = cls._read_state_json(UPDATE_PREV_FILE)
                cls._write_state_json(
                    UPDATE_PREV_FILE,
                    {**kept, "installedDigests": cls._installed_digests(Path(binary))},
                )
        cls._settle_aside_backup(prior, keep_new=answer["fields"]["changed"])
        return answer

    @classmethod
    def _updated(cls, ok: bool, summary: str, prev_ver: str) -> dict[str, Any]:
        """Records how an update ended, for the dashboard, and answers it."""
        new_ver = cls._installed_version() if ok else prev_ver
        changed = ok and new_ver != prev_ver
        restart_needed = list(RESTART_GROUPS) if ok else []
        # Not at the top: that package takes a while to load.
        from dreamference.vllm_server.psi_guard_unit import PsiGuardUnit

        if ok and (lost_guard := PsiGuardUnit.notice()) is not None and lost_guard not in summary:
            summary = f"{summary} {lost_guard}"
        cls._write_state_json(
            UPDATE_STATUS_FILE,
            {
                "ok": ok,
                "state": "ok" if ok else "failed",
                # An update can succeed and still leave something behind, such as the desktop app.
                "detail": summary if not ok or WARNING_SIGN in summary else "",
                "previousVersion": prev_ver,
                "version": new_ver,
                "at": int(time.time()),
            },
        )
        return {
            "ok": ok,
            "summary": summary,
            "fields": {
                "previousVersion": prev_ver,
                "version": new_ver,
                "changed": changed,
                "restartNeeded": restart_needed,
            },
        }

    @classmethod
    def _restart_unit(cls, unit: str) -> tuple[bool, str]:
        if cls.SERVICE_RESTART is not None:
            return cls.SERVICE_RESTART(unit)
        try:
            proc = subprocess.run(
                ["systemctl", "--user", "restart", unit],
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=30,
                check=False,
            )
        except OSError:
            return False, f"Service manager unavailable for {unit}."
        except subprocess.SubprocessError:
            return False, f"Restart timed out for {unit}."
        if proc.returncode != 0:
            detail = proc.stderr.strip() or f"Restart failed for {unit}."
            return False, detail
        return True, f"Restarted {unit}."

    @classmethod
    def _restart_gate(cls, fields: dict[str, Any]) -> dict[str, Any]:
        """Replaces the installed Linux gate using its existing port and image."""
        from dreamference.node.kept_model_gate import KeptModelGate
        from dreamference.vllm_server.model_gate import ModelGate

        fields["changed"] = False
        missing = "No model gate container was found. Run `ragon-admin server start`."
        try:
            listed = subprocess.run(
                [
                    "docker",
                    "ps",
                    "-a",
                    "--filter",
                    "label=ragon.model-gate=1",
                    "--format",
                    "{{.Names}}",
                ],
                capture_output=True,
                text=True,
                timeout=10,
                check=True,
            ).stdout
            gates = re.findall(r"^dreamference-gate-([0-9]{1,5})$", listed, re.MULTILINE)
            if not gates:
                return {"ok": False, "summary": missing, "fields": fields}
            if len(gates) != 1:
                return {
                    "ok": False,
                    "summary": "Multiple model gates were found.",
                    "fields": fields,
                }
            port = int(gates[0])
            name = ModelGate.container_name(port)
            found = subprocess.run(
                ["docker", "inspect", "--format", "{{.Image}} {{json .Args}}", name],
                capture_output=True,
                text=True,
                timeout=10,
                check=True,
            ).stdout.strip()
            # The engine runs on: its new gate serves the adapters that the old one did.
            image, _, arguments = found.partition(" ")
            adapters = KeptModelGate.adapters_of(arguments)
        except (OSError, subprocess.SubprocessError):
            return {
                "ok": False,
                "summary": "Could not read the model gate from Docker. See `ragon-admin server start`.",
                "fields": fields,
            }
        if not image:
            return {"ok": False, "summary": "The model gate has no image.", "fields": fields}
        fields.update(port=port, container=name)
        try:
            ok, summary = ModelGate.replace(port, image, adapters)
        except (OSError, subprocess.SubprocessError, SystemExit):
            return {
                "ok": False,
                "summary": "Could not replace the model gate. See `ragon-admin server start`.",
                "fields": fields,
            }
        fields["changed"] = True
        return {"ok": ok, "summary": summary, "fields": fields}

    @staticmethod
    def _signal_installed() -> bool:
        """Whether a Signal bridge is installed here, also one that is stopped or on a secondary."""
        from dreamference.audit.egress_audit import (
            SIGNAL_INSTANCE_PREFIX,
            SIGNAL_INSTANCE_SUFFIX,
            SIGNAL_UNIT,
            EgressAudit,
        )

        template = f"{SIGNAL_INSTANCE_PREFIX}{SIGNAL_INSTANCE_SUFFIX}"
        folder = Path(EgressAudit.SYSTEMD_SYSTEM_DIR)
        return any((folder / unit).is_file() for unit in (SIGNAL_UNIT, template))

    @classmethod
    def update_restart(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`update.restart`: restarts `server`, `web` or `bridges` on the updated binaries."""
        which = str(inputs.get("which") or "").strip()
        if which == SERVER_RESTART_GROUP:
            return cls._restart_gate({"which": which})
        units = RESTART_GROUP_UNITS.get(which)
        if units is None:
            return cls._refused("Field 'which' must be one of server, web or bridges.")
        bridges = which == BRIDGES_RESTART_GROUP
        restarted: list[str] = []
        for unit in units:
            ok, detail = cls._restart_unit(unit)
            if bridges and not ok and detail.endswith(f"Unit {unit} not found."):
                continue  # never set up, or just removed: systemd knows each folder a unit can be in
            if not ok:
                return {
                    "ok": False,
                    "summary": detail,
                    "fields": {"which": which, "restarted": restarted, "changed": bool(restarted)},
                }
            restarted.append(unit)
        summary = f"Restarted {which} ({', '.join(restarted)})." if restarted else NO_CHAT_SERVICE
        if bridges and cls._signal_installed():
            summary = f"{summary} {SIGNAL_REFRESH}"
        if units == RESTART_GROUP_UNITS["web"]:
            # From 0.9.11 only the primary serves the web UI: say where it is now (one line).
            elsewhere = NodeSettings.web_elsewhere_line()
            if elsewhere is not None:
                summary = f"{summary} {elsewhere}"
        return {
            "ok": True,
            "summary": summary,
            "fields": {"which": which, "units": restarted, "changed": bool(restarted)},
        }

    @classmethod
    def _ordered_roll_nodes(cls, requested: object) -> list[str]:
        from dreamference.admin.local_reads import AdminLocalReads

        own = NodeIdentity.read() or ""
        known = AdminLocalReads.known_node_ids()
        if isinstance(requested, list) and requested:
            candidates = [str(item).strip() for item in requested if str(item).strip()]
        else:
            candidates = list(known) if known else ([own] if own else [])
        members = [nid for nid in candidates if nid != own]
        return [*members, own] if own in candidates else members

    @classmethod
    def _call_remote_update(
        cls, node_id: str, subpath: str, payload: dict[str, Any]
    ) -> dict[str, Any]:
        if cls.REMOTE_NODE_CALL is not None:
            return cls.REMOTE_NODE_CALL(node_id, subpath, payload)
        held = NodeApiRoute.credential(node_id)
        if held is None:
            return {"ok": False, "summary": f"Node {node_id} has no readable Admin API key."}
        quoted = urllib.parse.quote(node_id, safe="")
        path = f"/api/admin/v1/nodes/{quoted}/{subpath}"
        headers = {"Idempotency-Key": f"00000000-0000-4000-8000-{secrets.token_hex(6)}"}
        try:
            status, raw = NodeApiRoute.send(
                held, "POST", path, json.dumps(payload).encode("utf-8"), headers, timeout=60.0
            )
        except (OSError, http.client.HTTPException):
            return {"ok": False, "summary": f"Connection to node {node_id} failed."}
        try:
            parsed = json.loads(raw)
        except ValueError:
            parsed = {}
        body = parsed if isinstance(parsed, dict) else {}
        if status == http.client.ACCEPTED:
            # An Operation, not a result: the node's `ragon update` is still to run (or to fail).
            return cls._await_operation(node_id, held, body)
        if status == http.client.OK:
            res = body.get("result")
            fields = res if isinstance(res, dict) else body
            return {"ok": True, "summary": f"Node {node_id} updated.", "fields": fields}
        err = body.get("error")
        msg = err.get("message") if isinstance(err, dict) else None
        code = err.get("code") if isinstance(err, dict) else None
        return {
            "ok": False,
            "summary": str(msg or f"Node {node_id} answered HTTP {status}."),
            **({"refused": code} if code in CODES else {}),
        }

    @classmethod
    def _await_operation(
        cls, node_id: str, held: dict[str, str], operation: dict[str, Any]
    ) -> dict[str, Any]:
        """Poll a member's accepted Operation to a terminal state; only `succeeded` counts as updated."""
        op_id = str(operation.get("id") or "")
        if not op_id:
            return {
                "ok": False,
                "summary": f"Node {node_id} accepted the update without an operation id.",
            }
        path = (
            f"/api/admin/v1/nodes/{urllib.parse.quote(node_id, safe='')}"
            f"/operations/{urllib.parse.quote(op_id, safe='')}"
        )
        deadline = time.monotonic() + cls.OPERATION_TIMEOUT_S
        current = operation
        while True:
            state = str(current.get("state") or "")
            if state in OPERATION_DONE:
                res = current.get("result")
                fields = res if isinstance(res, dict) else {}
                return {"ok": True, "summary": f"Node {node_id} updated.", "fields": fields}
            if state in OPERATION_FAILED:
                res = current.get("result")
                err = current.get("error")
                msg = err.get("message") if isinstance(err, dict) else None
                return {
                    "ok": False,
                    "summary": str(msg or f"Update on node {node_id} ended {state}."),
                    **({"fields": res} if isinstance(res, dict) else {}),
                }
            if time.monotonic() >= deadline:
                return {
                    "ok": False,
                    "summary": f"Update on node {node_id} did not finish within {int(cls.OPERATION_TIMEOUT_S)} s.",
                }
            time.sleep(cls.OPERATION_POLL_S)
            try:
                status, raw = NodeApiRoute.send(held, "GET", path, None, {}, timeout=60.0)
            except (OSError, http.client.HTTPException):
                return {"ok": False, "summary": f"Connection to node {node_id} failed."}
            if status != http.client.OK:
                return {
                    "ok": False,
                    "summary": f"Node {node_id} answered HTTP {status} for its update.",
                }
            try:
                parsed = json.loads(raw)
            except ValueError:
                parsed = {}
            current = parsed if isinstance(parsed, dict) else {}

    @classmethod
    def update_roll(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`update.roll`: updates one node at a time, primary last, stopping on the first failure."""
        targets = cls._ordered_roll_nodes(inputs.get("nodes"))
        if not targets:
            return cls._refused("No target nodes selected for rolling update.")
        own = NodeIdentity.read() or ""
        rows: list[dict[str, Any]] = []
        changed_nodes: list[str] = []
        changed = False
        for nid in targets:
            ans = (
                cls.update_run({})
                if nid == own
                else cls._call_remote_update(nid, "updates:run", {})
            )
            ok = ans.get("ok") is True
            raw_fields = ans.get("fields")
            fields: Mapping[str, Any] = raw_fields if isinstance(raw_fields, Mapping) else {}
            if (ok and fields.get("changed") is not False) or fields.get("changed") is True:
                changed = True
            rows.append(
                {
                    "id": nid,
                    "node": nid,
                    "ok": ok,
                    "previousVersion": fields.get("previousVersion"),
                    "version": fields.get("version"),
                    "summary": str(ans.get("summary") or ""),
                }
            )
            if not ok:
                cls._write_state_json(
                    UPDATE_ROLL_FILE,
                    {"nodes": changed_nodes, "items": rows, "at": int(time.time())},
                )
                return {
                    "ok": False,
                    "summary": f"Rolling update stopped on {nid}: {ans.get('summary')}",
                    "fields": {
                        "items": rows,
                        "completedNodes": changed_nodes,
                        "stoppedOn": nid,
                        "changed": changed,
                    },
                }
            changed_nodes.append(nid)
        cls._write_state_json(
            UPDATE_ROLL_FILE, {"nodes": changed_nodes, "items": rows, "at": int(time.time())}
        )
        return {
            "ok": True,
            "summary": f"Rolling update completed across {len(rows)} node(s).",
            "fields": {"items": rows, "completedNodes": changed_nodes, "changed": True},
        }

    @classmethod
    def _own_rollback(cls, inputs: Mapping[str, Any], targets: list[str]) -> dict[str, Any]:
        with cls._update_lock() as held:
            if held is None:
                return cls._refused("An update is running on this node.", code="busy")
            refusal = UpdateGenerations.refusal(inputs, targets, NodeIdentity.read() or "")
            if refusal is not None:
                return cls._refused(refusal[1], code=refusal[0])
            if inputs.get("previous"):
                return cls._generation_rollback(str(inputs["previous"]))
            undone = cls._undo_locked(restart=True)
            # Undoing a cut-off update is the way back that was asked for, not one version more.
            if undone is not None and (undone["ok"] is not True or undone["fields"]["changed"]):
                return undone
            return cls._local_rollback()

    @classmethod
    def _local_rollback(cls, *, record_status: bool = True) -> dict[str, Any]:
        prev = cls._read_state_json(UPDATE_PREV_FILE)
        backup = Path(str(prev.get("backupPath") or ""))
        target = Path(str(prev.get("binaryPath") or cls._ragon_executable()))
        if not str(prev.get("backupPath") or "") or not backup.is_file():
            return cls._refused(
                "No previous release backup is stored on this node.", code="unavailable"
            )
        if not record_status:
            return cls._restore_local_backup(prev, target, backup, record_status=False)
        return cls._restore_checked_backup(prev, target, backup)

    @classmethod
    def _restore_checked_backup(
        cls, prev: Mapping[str, Any], target: Path, backup: Path
    ) -> dict[str, Any]:
        # A terminal updater takes this lock before replacing the launcher and its siblings.
        with contextlib.ExitStack() as stack:
            try:
                fd = os.open(
                    target.with_name(INSTALL_LOCK_FILE), os.O_RDWR | os.O_CREAT, PRIVATE_FILE_MODE
                )
                handle = stack.enter_context(os.fdopen(fd, "r+"))
                FileLock.lock(handle, wait=False)
                installed = prev.get("installedDigests")
                matches = bool(installed) and installed == cls._installed_digests(target)
            except BlockingIOError:
                return cls._unchanged("An installation is running on this node.", code="busy")
            except OSError:
                return cls._unchanged(
                    "Could not verify the installed programs for rollback.", code="unavailable"
                )
            if not matches:
                return cls._unchanged(
                    "The stored rollback backup does not match the installed programs.",
                    code="unavailable",
                )
            answer = cls._restore_local_backup(prev, target, backup, record_status=True)
            if answer["ok"] is not True:
                return answer
            with contextlib.suppress(OSError):
                (cls._admin_state_dir() / UPDATE_PREV_FILE).unlink()
                for path in cls._backup_files(prev):
                    path.unlink(missing_ok=True)
            return answer

    @classmethod
    def _restore_local_backup(
        cls, prev: Mapping[str, Any], target: Path, backup: Path, *, record_status: bool
    ) -> dict[str, Any]:
        tmp = target.with_name(f".{target.name}.restore.{os.getpid()}.tmp")
        try:
            shutil.copy2(backup, tmp)
            tmp.chmod(EXEC_FILE_MODE)
            tmp.replace(target)
        except OSError:
            with contextlib.suppress(OSError):
                tmp.unlink()
            return {
                "ok": False,
                "summary": "Could not restore the previous Ragon binary.",
                "fields": {"changed": False},
            }
        failed = cls._restore_siblings(prev, target)
        version_text = prev.get("versionText")
        if isinstance(version_text, str):
            version_file = target.parent.parent / "VERSION"
            version_tmp = version_file.with_name(f".VERSION.restore.{os.getpid()}.tmp")
            try:
                if version_file.is_symlink():
                    raise OSError("VERSION is a link")
                with version_tmp.open("x", encoding="utf-8") as handle:
                    handle.write(version_text)
                version_tmp.chmod(
                    version_file.stat().st_mode & 0o777 if version_file.exists() else 0o644
                )
                version_tmp.replace(version_file)
            except OSError:
                with contextlib.suppress(OSError):
                    version_tmp.unlink()
                failed.append("VERSION")
        if failed:
            return {
                "ok": False,
                "summary": f"Restored ragon but not {', '.join(sorted(failed))}.",
                "fields": {"changed": True},
            }
        restored_ver = str(prev.get("previousVersion") or cls._installed_version())
        summary = f"Restored programs from {restored_ver}."
        if record_status:
            running = cls._units_started_since(prev.get("at"))
            if running:
                summary += (
                    f" These units may still run the newer release: {', '.join(running)}."
                    " See update.restart."
                )
            cls._write_state_json(
                UPDATE_STATUS_FILE,
                {
                    "ok": True,
                    "state": "ok",
                    "detail": summary,
                    "version": restored_ver,
                    "at": int(time.time()),
                },
            )
        return {
            "ok": True,
            "summary": summary,
            "fields": {"version": restored_ver, "changed": True},
        }

    @classmethod
    def _unchanged(cls, message: str, code: str) -> dict[str, Any]:
        """A refusal before the rollback began, so the installed version is the same."""
        return {**cls._refused(message, code=code), "fields": {"changed": False}}

    @classmethod
    def _generation_rollback(cls, previous: str) -> dict[str, Any]:
        """Starts the confirmed rollback through the root helper, in a unit of its own, and waits.

        `ragon-rescue` checks everything again under its own lock, so only its answer for this job says
        how the rollback ended. If this process is stopped before that, `AdminJobs.interrupt` asks.
        """
        from dreamference.admin.runner import AdminRunner
        from dreamference.vllm_server.host_root_helper import HostRootHelper

        if not UpdateGenerations.helper_can(HostRootHelper.status()):
            return cls._unchanged(
                "The root helper of this node cannot start it. Run on the node:"
                f" {UpdateGenerations.command()}",
                code=MANUAL,
            )
        why = UpdateGenerations.why_not()
        if why is not None:
            return cls._unchanged(why, code="unavailable")
        job = AdminRunner.current_job()
        if job is None:
            return cls._unchanged("A rollback runs only as an Admin job.", code="not_long")
        try:
            ok, summary = cls._call_helper(VERB, [previous], job)
        except RootTicketError:
            return cls._unchanged("The key that signs root tickets cannot be used.", code="ticket")
        if ok:
            return UpdateGenerations.wait(job)
        return {
            "ok": False,
            "summary": summary or "The root helper refused the rollback.",
            "fields": {"changed": False},
        }

    @classmethod
    def _rollback_targets(cls, inputs: Mapping[str, Any], own: str) -> list[str]:
        raw_nodes = inputs.get("nodes")
        if isinstance(raw_nodes, list) and raw_nodes:
            return [str(item).strip() for item in raw_nodes if str(item).strip()]
        last_roll = cls._read_state_json(UPDATE_ROLL_FILE).get("nodes")
        if isinstance(last_roll, list) and last_roll:
            return [str(item) for item in reversed(last_roll) if str(item)]
        return [own] if own else []

    @classmethod
    def rollback_refusal(cls, inputs: Mapping[str, Any]) -> dict[str, Any] | None:
        """Why this node does not take an `update.rollback`; asked before its job starts, too."""
        own = NodeIdentity.read() or ""
        refusal = UpdateGenerations.refusal(inputs, cls._rollback_targets(inputs, own), own)
        return None if refusal is None else cls._unchanged(refusal[1], code=refusal[0])

    @classmethod
    def update_rollback(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`update.rollback`: back to the kept version, or the previous programs in reverse roll order.

        A machine that keeps whole versions takes only a confirmed request for itself alone.
        """
        own = NodeIdentity.read() or ""
        targets = cls._rollback_targets(inputs, own)
        if not targets:
            return cls._refused("No nodes recorded for rollback.", code="unavailable")
        # Before the first node changes, and not only when this node's turn comes.
        refused = cls.rollback_refusal(inputs)
        if refused is not None:
            return refused
        if inputs.get("previous"):
            # For this node alone, and in the words of `ragon-rescue`.
            return cls._own_rollback(inputs, targets)
        rows: list[dict[str, Any]] = []
        changed = False
        for nid in targets:
            ans = (
                cls._own_rollback(inputs, targets)
                if nid == own
                else cls._call_remote_update(nid, "updates:rollback", {"nodes": [nid]})
            )
            ok = ans.get("ok") is True
            raw_fields = ans.get("fields")
            fields: Mapping[str, Any] = raw_fields if isinstance(raw_fields, Mapping) else {}
            if (ok and fields.get("changed") is not False) or fields.get("changed") is True:
                changed = True
            rows.append(
                {
                    "id": nid,
                    "node": nid,
                    "ok": ok,
                    "version": fields.get("version"),
                    "summary": str(ans.get("summary") or ""),
                }
            )
            if not ok:
                return {
                    "ok": False,
                    "summary": f"Rollback stopped on {nid}: {ans.get('summary')}",
                    "fields": {"items": rows, "stoppedOn": nid, "changed": changed},
                    **({"refused": ans["refused"]} if ans.get("refused") else {}),
                }
        return {
            "ok": True,
            "summary": f"Restored programs on {len(rows)} node(s). See each node's result for restart status.",
            "fields": {"items": rows, "changed": True},
        }

    @classmethod
    def update_full(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`update.full`: returns the manual `ragon-admin node provision` step without running sudo."""
        all_flag = inputs.get("all") is True
        raw_nodes = inputs.get("nodes")
        selected = (
            [str(n).strip() for n in raw_nodes if str(n).strip()]
            if isinstance(raw_nodes, list)
            else []
        )
        if all_flag or not selected:
            cmd = "ragon-admin node provision --all"
            items = [{"id": "all", "target": "all", "command": cmd}]
        else:
            items = [
                {"id": nid, "target": nid, "command": f"ragon-admin node provision {nid}"}
                for nid in selected
            ]
            cmd = " && ".join(row["command"] for row in items)
        return {
            "ok": True,
            "summary": cmd,
            "fields": {"manual": cmd, "command": cmd, "items": items},
        }

    @staticmethod
    def _job_entry_is_open(entry: Path, current_job: str) -> bool:
        if not entry.is_dir() or entry.name == current_job:
            return False
        rec_file = entry / "record.json"
        if not rec_file.is_file():
            return False
        try:
            rec = json.loads(rec_file.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return False
        return isinstance(rec, Mapping) and rec.get("state") in OPEN_STATES

    @classmethod
    def _other_job_running(cls) -> bool:
        return bool(cls._other_jobs())

    @classmethod
    def _other_jobs(cls) -> list[str]:
        """The actions of the jobs open on this node, this one's own job left out."""
        jobs_root = AdminJobs.state_dir() / "admin-jobs"
        if not jobs_root.is_dir():
            return []
        current_job = os.environ.get("RAGON_ADMIN_JOB_ID", "")
        try:
            entries = list(jobs_root.iterdir())
        except OSError:
            return []
        return [
            str((AdminJobs.read(entry.name) or {}).get("action") or "An Admin job")
            for entry in entries
            if cls._job_entry_is_open(entry, current_job)
        ]

    @classmethod
    def _call_helper(
        cls, verb: str, args: list[str], job: str, node: str | None = None
    ) -> tuple[bool, str]:
        """Runs one ticketed verb of the root helper; `job` names the ticket outside an Admin job.

        Raises:
            RootTicketError: This node has no key that signs a ticket.
        """
        from dreamference.node.move_primary import MovePrimary

        ticket = RootTicket.issue(
            str(MovePrimary.paths()["ticketKey"]),
            os.environ.get("RAGON_ADMIN_JOB_ID") or job,
            node or NodeIdentity.read() or "",
            verb,
            args,
        )
        proc = RootTicket.call(verb, args, ticket)
        return proc.returncode == 0, (proc.stderr or proc.stdout or "").strip()

    @staticmethod
    def _take_back_reboot(reason: str, asked_at: int) -> str:
        """Takes back the record of a refused request; what to add to the refusal when that fails."""
        try:
            NodeRebootRecord.discard(reason, asked_at)
        except OSError as error:
            return (
                f" The record of this request could not be removed ({error}), so the monitor takes"
                " any restart in the next 15 minutes for an expected one."
            )
        return ""

    @classmethod
    def _execute_power(
        cls, inputs: Mapping[str, Any], *, verb_arg: str, reason: str
    ) -> dict[str, Any]:
        own = NodeIdentity.read() or ""
        target = str(inputs.get("name") or "").strip()
        if not target or (own and target != own):
            return cls._refused("Target node name does not match this node.")
        force = inputs.get("force") is True
        running = [] if force else cls._other_jobs()
        if running:
            return cls._refused(
                f"Running on this node, and stopped by a {reason}: {', '.join(running)}."
                " Pass force=true to proceed.",
                code="busy",
            )
        asked_at = int(time.time())
        NodeRebootRecord.record(reason, now=asked_at)
        args = [verb_arg, "--force"] if force else [verb_arg]
        node_id = own or target
        if cls.POWER_CALL is not None:
            ok, summary = cls.POWER_CALL(node_id, args, reason)
            if not ok:
                summary += cls._take_back_reboot(reason, asked_at)
            return {
                "ok": ok,
                "summary": summary,
                "fields": {"node": node_id, "action": reason, "force": force, "changed": ok},
            }
        try:
            ok, detail = cls._call_helper("power", args, f"pwr-{secrets.token_hex(8)}", node_id)
        except RootTicketError:
            return cls._refused(
                "This node lacks the admin-ticket signing key required for root power commands."
                + cls._take_back_reboot(reason, asked_at),
                code="ticket",
            )
        except OSError:
            ok, detail = False, "The root helper could not start the power command."
        summary = detail or (f"Node {reason} initiated." if ok else f"Node {reason} refused.")
        if not ok:
            summary += cls._take_back_reboot(reason, asked_at)
        return {
            "ok": ok,
            "summary": summary,
            "fields": {"node": node_id, "action": reason, "force": force, "changed": ok},
        }

    @classmethod
    def node_reboot(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`node.reboot`: records an expected reboot and invokes the root helper `power reboot`."""
        return cls._execute_power(inputs, verb_arg="reboot", reason="reboot")

    @classmethod
    def node_shutdown(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`node.shutdown`: records an expected shutdown and invokes the root helper `power poweroff`."""
        return cls._execute_power(inputs, verb_arg="poweroff", reason="shutdown")

    @classmethod
    def services_restart(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`services.restart`: restarts one named Ragon service on this node."""
        own = NodeIdentity.read() or ""
        node = str(inputs.get("node") or "").strip()
        if not node or (own and node != own):
            return cls._refused("Target node does not match this node.")
        service = str(inputs.get("service") or "").strip()
        if service == MODEL_SERVER_SERVICE:
            return cls._restart_gate({"node": node, "service": service})
        unit = SERVICE_UNITS.get(service)
        if unit is None:
            return cls._refused("Unknown Ragon service.")
        ok, summary = cls._restart_unit(unit)
        return {
            "ok": ok,
            "summary": summary,
            "fields": {"node": node, "service": service, "unit": unit, "changed": ok},
        }

    @classmethod
    def node_services(cls) -> list[str]:
        """Allowed service names for `pick:node.services`."""
        return list(SERVICE_UNITS)

    @classmethod
    def apply_picker_lists(
        cls, action: str, lists: Mapping[str, Any] | None, resolved: dict[str, Any]
    ) -> None:
        """Populates `node.list` and `node.services` picker choices for update, power and service actions."""
        if lists is not None:
            return
        if action in (
            UPDATE_ROLL,
            UPDATE_ROLLBACK,
            UPDATE_FULL,
            NODE_REBOOT,
            NODE_SHUTDOWN,
            SERVICES_RESTART,
        ):
            from dreamference.admin.local_reads import AdminLocalReads

            known = AdminLocalReads.known_node_ids()
            own = NodeIdentity.read()
            if own and own not in known:
                known = [own, *known]
            resolved.setdefault(NODE_LIST_NAME, known)
        if action == SERVICES_RESTART:
            resolved.setdefault(NODE_SERVICES_LIST, cls.node_services())
