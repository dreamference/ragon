"""Read-only dumb-HTTP bare Git repository materialized from the verified plugin mirror (V18, Q4)."""

import io
import json
import os
import re
import shutil
import subprocess
import tarfile
import tempfile
import zlib
from pathlib import Path
from typing import Any, Final

GIT_PREFIX: Final[str] = "/ragon/v1/plugins.git"
GIT_TIMEOUT_S: Final[float] = 30.0
GIT_CONFIG_TRUE: Final[bytes] = b"true"
BUNDLE_MEMBER_CAP: Final[int] = 4096
BUNDLE_BYTES_CAP: Final[int] = 64 * 1024 * 1024
LOOSE_DIR_LEN: Final[int] = 2
LOOSE_FILE_LEN: Final[int] = 38
OBJECT_PATH_PARTS: Final[int] = 3
OBJECTS_DIR: Final[str] = "objects"
PACK_DIR: Final[str] = "pack"
PACK_SUFFIXES: Final[tuple[str, ...]] = (".pack", ".idx")
HEX_LOWER_RE: Final[re.Pattern[str]] = re.compile(r"^[0-9a-f]+$")
SAFE_PACK_RE: Final[re.Pattern[str]] = re.compile(r"^pack-[0-9a-f]{40,64}\.(?:pack|idx)$")
BACKSLASH: Final[str] = "\\"
EXEC_BITS: Final[int] = 0o111
DOT_PARTS: Final[frozenset[str]] = frozenset({"", ".", ".."})
NT: Final[str] = "nt"
WINDOWS: Final[bool] = os.name == NT
WINDOWS_INVALID_PART_RE: Final[re.Pattern[str]] = re.compile(
    r'[:<>"|?*\x00-\x1f]|[. ]$'
    r"|^(?:CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|(?:COM|LPT)[1-9¹²³]) *(?:\.|$)",
    re.IGNORECASE,
)
EXACT_TEXT_FILES: Final[frozenset[str]] = frozenset(
    {"HEAD", "info/refs", "packed-refs", "objects/info/packs"}
)


class AccountsPluginGit:
    """Builds and serves a read-only dumb-HTTP bare Git repository for the mirrored plugins."""

    def __init__(self, cache_root: Path) -> None:
        """Store materialized bare repositories under ``cache_root``.

        Args:
            cache_root: Writable cache directory inside the primary's accounts folder.
        """
        self.cache_root = cache_root

    @classmethod
    def content_type(cls, subpath: str) -> str:
        """Return the HTTP Content-Type for a dumb-HTTP Git file path.

        Args:
            subpath: Validated relative path under the bare repository.

        Returns:
            str: MIME type for the Git client.
        """
        if subpath in EXACT_TEXT_FILES:
            return "text/plain; charset=utf-8"
        if subpath.endswith(".pack"):
            return "application/x-git-packed-objects"
        if subpath.endswith(".idx"):
            return "application/x-git-packed-objects-toc"
        return "application/x-git-loose-object"

    @classmethod
    def allowed_subpath(cls, subpath: str) -> bool:
        """Check whether ``subpath`` names an allowed read-only dumb-HTTP Git artifact.

        Args:
            subpath: Relative path below ``/ragon/v1/plugins.git/``.

        Returns:
            bool: True when ``subpath`` is a canonical dumb-HTTP Git read target.
        """
        if BACKSLASH in subpath:
            return False
        parts = subpath.split("/")
        if any(part in DOT_PARTS for part in parts):
            return False
        if subpath in EXACT_TEXT_FILES:
            return True
        if len(parts) == OBJECT_PATH_PARTS and parts[0] == OBJECTS_DIR:
            if parts[1] == PACK_DIR:
                return bool(SAFE_PACK_RE.fullmatch(parts[2]))
            return (
                len(parts[1]) == LOOSE_DIR_LEN
                and len(parts[2]) == LOOSE_FILE_LEN
                and bool(HEX_LOWER_RE.fullmatch(parts[1] + parts[2]))
            )
        return False

    @staticmethod
    def _bundle_target(dest: Path, root: Path, name: str) -> Path:
        """Validate a member and return its path before any member filesystem writes."""
        parts = name.split("/")
        if BACKSLASH in name or any(part in DOT_PARTS for part in parts):
            raise ValueError(f"unsafe bundle path {name!r}")
        if WINDOWS and any(WINDOWS_INVALID_PART_RE.search(part) for part in parts):
            raise ValueError(f"unsafe bundle path {name!r}")
        target = dest / name
        if root not in target.resolve().parents:
            raise ValueError(f"unsafe bundle path {name!r}")
        return target

    @classmethod
    def _unpack_bundle_into(cls, bundle_bytes: bytes, dest: Path) -> list[Path]:
        """Extract a verified plugin bundle with strict bounds and return its executable paths."""
        dest.mkdir(parents=True, exist_ok=True)
        root = dest.resolve()
        executables: list[Path] = []
        seen = 0
        total = 0
        with tarfile.open(fileobj=io.BytesIO(bundle_bytes), mode="r:gz") as tar:
            for member in tar:
                seen += 1
                if seen > BUNDLE_MEMBER_CAP:
                    raise ValueError("plugin bundle exceeds member limit")
                trimmed = member.name.rstrip("/")
                if not trimmed:
                    continue
                target = cls._bundle_target(dest, root, trimmed)
                if member.isdir():
                    target.mkdir(parents=True, exist_ok=True)
                    continue
                if not member.isfile():
                    raise ValueError(f"unsupported bundle member {member.name!r}")
                total += member.size
                if total > BUNDLE_BYTES_CAP:
                    raise ValueError("plugin bundle exceeds byte limit")
                extracted = tar.extractfile(member)
                if extracted is None:
                    raise ValueError(f"unreadable bundle member {member.name!r}")
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(extracted.read())
                if member.mode & EXEC_BITS:
                    target.chmod(target.stat().st_mode | EXEC_BITS)
                    executables.append(target)
        return executables

    @classmethod
    def _run_git(cls, args: list[str], cwd: Path, *, stdin: bytes | None = None) -> bytes:
        """Run one local ``git`` command with a clean, prompt-free environment."""
        env = {
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            "HOME": str(cwd),
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_TERMINAL_PROMPT": "0",
            "GIT_AUTHOR_NAME": "ragon",
            "GIT_AUTHOR_EMAIL": "noreply@ragon.local",
            "GIT_COMMITTER_NAME": "ragon",
            "GIT_COMMITTER_EMAIL": "noreply@ragon.local",
            "GIT_AUTHOR_DATE": "2026-01-01T00:00:00Z",
            "GIT_COMMITTER_DATE": "2026-01-01T00:00:00Z",
        }
        return subprocess.run(
            ["git", *args],
            cwd=cwd,
            env=env,
            input=stdin,
            check=True,
            capture_output=True,
            timeout=GIT_TIMEOUT_S,
        ).stdout

    @classmethod
    def _stage_executable_modes(cls, worktree: Path, executables: list[Path]) -> None:
        """Restore executable bits for bundle files that Git added to the index."""
        ignore_case = (
            cls._run_git(
                ["config", "--type=bool", "--default=false", "--get", "core.ignorecase"], worktree
            ).strip()
            == GIT_CONFIG_TRUE
        )
        executable_paths = {path.relative_to(worktree).as_posix() for path in executables}
        if ignore_case:
            executable_paths = {path.casefold() for path in executable_paths}
        staged = cls._run_git(["ls-files", "--stage", "-z"], worktree)
        paths = []
        # Git can omit files under nested metadata even when add uses -f.
        for entry in staged.split(b"\0")[:-1]:
            metadata, path = entry.split(b"\t", 1)
            name = os.fsdecode(path)
            if ignore_case:
                name = name.casefold()
            if metadata.startswith((b"100644 ", b"100755 ")) and name in executable_paths:
                paths.append(path + b"\0")
        if paths:
            cls._run_git(
                ["update-index", "--chmod=+x", "-z", "--stdin"], worktree, stdin=b"".join(paths)
            )

    def ensure_bare_repo(
        self, snapshot_digest: str, plugins: dict[str, dict[str, Any]]
    ) -> Path | None:
        """Materialize and cache the bare Git repository for ``snapshot_digest``.

        Args:
            snapshot_digest: Hex SHA-256 identifying the current mirror + local plugin set.
            plugins: Verified plugins keyed by id, each carrying ``bundle`` bytes and metadata.

        Returns:
            Path | None: Bare repository path, or None if ``git`` is unavailable or empty.
        """
        if not plugins or shutil.which("git") is None:
            return None
        self.cache_root.mkdir(parents=True, exist_ok=True)
        # Older cached trees may have lost the executable modes from their bundles.
        target = self.cache_root / f"v2-{snapshot_digest}.git"
        if (target / "HEAD").is_file() and (target / "info" / "refs").is_file():
            return target

        with tempfile.TemporaryDirectory(dir=self.cache_root) as tmp:
            work_root = Path(tmp)
            worktree = work_root / "tree"
            worktree.mkdir()
            mp_entries = []
            executables: list[Path] = []
            for name in sorted(plugins):
                entry = plugins[name]
                try:
                    executables.extend(
                        self._unpack_bundle_into(entry["bundle"], worktree / "plugins" / name)
                    )
                except (OSError, EOFError, zlib.error, tarfile.TarError, ValueError):
                    # One unusable bundle is left out; it must not take the whole mirror down.
                    shutil.rmtree(worktree / "plugins" / name, ignore_errors=True)
                    continue
                mp_entries.append(
                    {
                        "name": name,
                        "source": {"source": "local", "path": f"./plugins/{name}"},
                        "policy": {
                            "installation": entry.get("installation_policy", "AVAILABLE"),
                            "authentication": entry.get("authentication_policy", "ON_INSTALL"),
                        },
                        "category": entry.get("category") or "General",
                    }
                )
            mp_path = worktree / ".agents" / "plugins" / "marketplace.json"
            mp_path.parent.mkdir(parents=True, exist_ok=True)
            mp_path.write_text(
                json.dumps(
                    {
                        "name": "ragon-curated",
                        "interface": {"displayName": "Curated"},
                        "plugins": mp_entries,
                    },
                    indent=2,
                    sort_keys=True,
                )
                + "\n",
                encoding="utf-8",
            )
            self._run_git(["init", "-q", "-b", "main"], worktree)
            self._run_git(["add", "-f", "."], worktree)
            if executables:
                # Windows working trees cannot convey POSIX execute bits to Git.
                self._stage_executable_modes(worktree, executables)
            self._run_git(["commit", "-q", "-m", "Plugin mirror snapshot"], worktree)
            staged_bare = work_root / "bare.git"
            self._run_git(["clone", "--bare", "-q", str(worktree), str(staged_bare)], work_root)
            self._run_git(["--git-dir", str(staged_bare), "update-server-info"], work_root)
            if not target.exists():
                staged_bare.replace(target)
        self._prune_except(target)
        return target if (target / "HEAD").is_file() else None

    def _prune_except(self, keep: Path) -> None:
        """Remove cached repositories of earlier snapshots so the cache holds one repository."""
        for stale in self.cache_root.glob("*.git"):
            if stale != keep and stale.is_dir():
                shutil.rmtree(stale, ignore_errors=True)

    def read_object(
        self, subpath: str, snapshot_digest: str, plugins: dict[str, dict[str, Any]]
    ) -> tuple[str, bytes] | None:
        """Read one allowed dumb-HTTP Git file from the cached bare repository.

        Args:
            subpath: Relative path below ``/ragon/v1/plugins.git/``.
            snapshot_digest: Current mirror snapshot digest.
            plugins: Verified plugin entries keyed by id.

        Returns:
            tuple[str, bytes] | None: ``(content_type, raw_bytes)`` or None when missing.
        """
        if not self.allowed_subpath(subpath):
            return None
        bare = self.ensure_bare_repo(snapshot_digest, plugins)
        if bare is None:
            return None
        candidate = (bare / subpath).resolve()
        if not candidate.is_relative_to(bare.resolve()) or not candidate.is_file():
            return None
        if candidate.is_symlink():
            return None
        return self.content_type(subpath), candidate.read_bytes()
