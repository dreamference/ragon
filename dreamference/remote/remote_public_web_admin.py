"""Read certificate status and run scheduled renewal and expiry notices (PW3)."""

import collections
import contextlib
import heapq
import io
import itertools
import json
import operator
import os
import re
import stat
import time
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any, Final, Never

from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_certificate import PublicWebCertificate
from dreamference.remote.remote_public_web_launchd import SLEEP_NOTE, PublicWebLaunchd
from dreamference.remote.remote_public_web_notice import PublicWebNotice, deliver
from dreamference.remote.remote_public_web_settings import PublicWebSettings
from dreamference.remote.remote_public_web_store import PublicWebStore
from dreamference.remote.remote_public_web_switch import PublicWebSwitch
from dreamference.remote.remote_public_web_timer import PublicWebTimer

EXIT_OK: Final[int] = 0
EXIT_FAILED: Final[int] = 1
# The web server's access log of the internet page (`public_log::FOLDER`).
ACCESS_LOG: Final[str] = ".local/state/dreamference/web-public"
# How many UTC days of it are kept (`public_log::KEPT_DAYS`).
ACCESS_LOG_DAYS: Final[int] = 30
OUTCOME_FAILED: Final[str] = "failed"

DAY_SECONDS: Final = 86_400
LOGIN_ROUTE: Final = "/auth/login"
ERROR_STATUS: Final = 400
REFUSAL_SUMMARY: Final = "RefusedSummary"
LOG_NAME: Final = re.compile(
    r"access-(0|[1-9][0-9]{0,11})"
    r"(?:\.failed|(?:\.refused|\.counts-(?:[01][0-9]|2[0-3]))?\.(?:older|recent))?\.jsonl"
)
POSIX: Final = "posix"
# No row is as long (`public_log::MAX_ROW_BYTES`), and how much is read at once.
ROW_LIMIT: Final = 8192
READ_BYTES: Final = 8 * ROW_LIMIT


class PublicWebAdmin:
    """The commands, on injected collaborators (the tests replace all of them)."""

    def __init__(
        self,
        certificate: PublicWebCertificate | None = None,
        settings: PublicWebSettings | None = None,
        notice: PublicWebNotice | None = None,
        timer: type[PublicWebTimer] = PublicWebTimer,
        switch: PublicWebSwitch | None = None,
    ) -> None:
        """Takes the node's real folders and the real ACME transport when none are given."""
        self.certificate = certificate or PublicWebCertificate(PublicWebStore())
        self.settings = settings or PublicWebSettings()
        self.notice = notice or PublicWebNotice()
        self.timer = timer
        self.switch = switch or PublicWebSwitch(self.settings)

    def _current(self) -> tuple[str, bool] | None:
        """The recorded name and authority; None (and a sentence) when off or the file is unusable."""
        try:
            return self.settings.read()
        except PublicRouteError as error:
            print(f"The public page is off: {error}")
            return None

    @staticmethod
    def _read_events(root: int, name: str, since: int) -> Iterator[dict[str, Any]]:
        # Match the native writer while it appends a row or updates a repetition count.
        import fcntl

        flags = os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW
        log = os.open(name, flags, dir_fd=root)
        with os.fdopen(log, "rb", buffering=0) as rows:
            metadata = os.fstat(rows.fileno())
            if (
                not stat.S_ISREG(metadata.st_mode)
                or metadata.st_mode & 0o077
                or metadata.st_nlink != 1
                or metadata.st_uid != os.geteuid()
            ):
                raise OSError("the access log is not a private regular file")

            @contextlib.contextmanager
            def unchanged() -> Iterator[None]:
                fcntl.flock(rows, fcntl.LOCK_SH)
                try:
                    yield
                finally:
                    fcntl.flock(rows, fcntl.LOCK_UN)

            yield from PublicWebAdmin._dated_events(rows, since, unchanged)

    @staticmethod
    def _log_days(root: int | Path, since: int) -> list[tuple[int, str]]:
        days = []
        with os.scandir(root) as entries:
            for entry in entries:
                match = LOG_NAME.fullmatch(entry.name)
                if match and (day := int(match[1])) >= since // DAY_SECONDS:
                    days.append((day, entry.name))
        return sorted(days)

    @classmethod
    def _ordered_events(
        cls, root: int | Path, since: int, read: Callable[[str], Iterator[dict[str, Any]]]
    ) -> Iterator[dict[str, Any]]:
        # Open at most one day's segments at once.
        for _, entries in itertools.groupby(cls._log_days(root, since), key=operator.itemgetter(0)):
            yield from heapq.merge(
                *(read(name) for _, name in entries), key=operator.itemgetter("time")
            )

    @classmethod
    def _windows_events(cls, folder: Path, since: int) -> Iterator[dict[str, Any]]:
        from dreamference.node.service_key import is_private_path

        def read(name: str) -> Iterator[dict[str, Any]]:
            path = folder / name
            with path.open("rb", buffering=0) as rows:
                info = os.fstat(rows.fileno())
                if (
                    not stat.S_ISREG(info.st_mode)
                    or info.st_nlink != 1
                    or not os.path.samestat(info, path.lstat())
                    or not is_private_path(path)
                ):
                    raise OSError("the access log is not a private regular file")
                yield from cls._dated_events(rows, since, contextlib.nullcontext)

        yield from cls._ordered_events(folder, since, read)

    @classmethod
    def _dated_events(
        cls,
        rows: io.FileIO,
        since: int,
        unchanged: Callable[[], contextlib.AbstractContextManager[None]],
    ) -> Iterator[dict[str, Any]]:
        """The whole rows, each read at once while `unchanged` holds; a cut last one is left out."""
        start = 0
        while True:
            with unchanged():
                rows.seek(start)
                part = rows.read(READ_BYTES)
            whole = part.rfind(b"\n") + 1
            if not whole:
                if len(part) >= ROW_LIMIT:
                    raise ValueError("the end of a file is longer than any of its rows")
                return
            start += whole
            for row in part[: whole - 1].split(b"\n"):
                event = json.loads(row.decode("utf-8"), parse_constant=cls._not_json)
                if (
                    isinstance(event, dict)
                    and isinstance(event.get("time"), int)
                    and event["time"] >= since
                ):
                    yield cls._with_count(event)

    @staticmethod
    def _not_json(constant: str) -> Never:
        """Python reads NaN and Infinity as numbers; a row of the web server never holds them."""
        raise ValueError(f"{constant} is not JSON")

    @staticmethod
    def _with_count(event: dict[str, Any]) -> dict[str, Any]:
        """The event with its count as a number: a merged row has two places, and which is in force."""
        match event.get("count", 1):
            case int():
                return event
            case [int(count), int(), 0] | [int(), int(count), 1]:
                return {**event, "count": count}
        raise ValueError("a row has no readable count")

    @staticmethod
    @contextlib.contextmanager
    def _private_folder() -> Iterator[int | Path | None]:
        """The log's folder, open and checked before anything in it is touched; None if absent."""
        folder = Path.home() / ACCESS_LOG
        if os.name != POSIX:
            from dreamference.node.service_key import is_private_path

            if not folder.exists():
                yield None
                return
            reparse_point = stat.FILE_ATTRIBUTE_REPARSE_POINT
            attributes = getattr(folder.lstat(), "st_file_attributes", reparse_point)
            if attributes & reparse_point or not is_private_path(folder):
                raise OSError("the access log directory is not private")
            yield folder
            return
        try:
            root = os.open(folder, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        except FileNotFoundError:
            yield None
            return
        try:
            metadata = os.fstat(root)
            if metadata.st_uid != os.geteuid() or metadata.st_mode & 0o077:
                raise OSError("the access log directory is not private")
            yield root
        finally:
            os.close(root)

    @classmethod
    def _events(cls, since: int) -> Iterator[dict[str, Any]]:
        with cls._private_folder() as root:
            yield from cls._folder_events(root, since)

    @classmethod
    def _folder_events(cls, root: int | Path | None, since: int) -> Iterator[dict[str, Any]]:
        if root is None:
            return
        if isinstance(root, Path):
            yield from cls._windows_events(root, since)
            return

        def read(name: str) -> Iterator[dict[str, Any]]:
            try:
                yield from cls._read_events(root, name, since)
            except FileNotFoundError:
                return  # Retention may have removed this day since enumeration.

        yield from cls._ordered_events(root, since, read)

    @staticmethod
    def _failed(event: dict[str, Any]) -> bool:
        return bool(
            event.get("reason") == REFUSAL_SUMMARY or event.get("status", 0) >= ERROR_STATUS
        )

    @classmethod
    def _remove_expired(cls, root: int | Path | None, oldest: int) -> bool:
        """Removes the files of the days before `oldest`; False when one could not be removed.

        Nothing is removed on Windows: there the checked folder is known by its path only, which may
        name another folder by the time a file in it is removed.
        """
        if not isinstance(root, int):
            return True
        removed = True
        for day, name in cls._log_days(root, 0):
            if day >= oldest:
                break
            try:
                os.unlink(name, dir_fd=root)
            except FileNotFoundError:
                continue  # The web server removed it first.
            except OSError as error:
                path = Path.home() / ACCESS_LOG / name
                print(
                    f"{path} is past its {ACCESS_LOG_DAYS} days and could not be removed: {error}"
                )
                removed = False
        return removed

    def log(self, *, failures: bool, lines: int) -> int:
        """`ragon-admin web public log`: the newest records of the access log, oldest first (PW-47).

        What is past its days is never shown, and removed first (not on Windows): the web server,
        which does the same on a timer, may not have run since.
        """
        oldest = int(time.time()) // DAY_SECONDS - (ACCESS_LOG_DAYS - 1)
        newest: collections.deque[str] = collections.deque(maxlen=max(lines, 0))
        found = False
        try:
            with self._private_folder() as root:
                removed = self._remove_expired(root, oldest)
                events = self._folder_events(root, oldest * DAY_SECONDS)
                for event in filter(self._failed, events) if failures else events:
                    found = True
                    newest.append(json.dumps(event, ensure_ascii=True))
        except (OSError, ValueError, TypeError) as error:
            print(f"Could not read the public access log: {error}")
            return EXIT_FAILED
        kind = "refused request" if failures else "request"
        if newest:
            print("\n".join(newest))
        elif not found:
            print(f"No {kind} from the internet has been logged.")
        return EXIT_OK if removed else EXIT_FAILED

    def _show_counts(self) -> None:
        failed = locked = 0
        try:
            now = int(time.time())
            for event in self._events(now - DAY_SECONDS):
                if event["time"] > now:
                    continue
                if event.get("route") == LOGIN_ROUTE and self._failed(event):
                    failed += int(event.get("count", 1))
                locked += event.get("lockout") is True
        except (OSError, ValueError, TypeError) as error:
            print(f"Could not read the public access log: {error}")
        else:
            print(f"Last 24 hours: {failed} failed sign-ins, {locked} lockouts")

    def status(self) -> int:
        """Prints the lines of the page's certificate, "expired" first, then the setting and the timer."""
        if self.switch.close_if_airgapped():
            self._show_counts()
            return EXIT_OK
        current = self._current()
        if current is None:
            if self.switch.tunnel.enabled():
                print(
                    "The route's tunnel is still installed and may run: "
                    "`ragon-admin web public disable` stops and removes it."
                )
            if self.switch.closed_marker.is_file():
                print("`/airgapped on` closed the public page.")
            print("The public page is off. `ragon-admin web public enable` turns it on.")
            self._show_counts()
            return EXIT_OK
        name, staging = current
        self.certificate.look_at_caa(name, staging=staging)
        report = self.certificate.report(name, staging=staging)
        if report and report.caa_notice:
            self._store_notice(name, staging, report.caa_notice, caa=True)
        lines = report.lines if report else [f"no certificate is kept for {name}"]
        print("\n".join(lines))
        print(f"public page: on, name {name}, authority {'staging' if staging else 'production'}")
        print(f"renewal timer: {self.timer.state()}")
        print(f"route tunnel: {self.switch.tunnel.state()}")
        if PublicWebLaunchd.here():
            print(f"note: {SLEEP_NOTE}")
        self._show_counts()
        return EXIT_OK

    def deny(self, user: str, store: PublicWebStore | None = None) -> int:
        """`ragon-admin web public deny <user>`: bars the account from the internet (PW-6).

        The node's sign-in reads the list for every request, so the account's internet sessions
        end at their next request (PW-31); the account stays valid on the LAN.
        """
        return self._bar(user, True, store or PublicWebStore())

    def allow(self, user: str, store: PublicWebStore | None = None) -> int:
        """`ragon-admin web public allow <user>`: lifts the internet bar; ended sessions stay ended."""
        return self._bar(user, False, store or PublicWebStore())

    def unlock(self, user: str, store: PublicWebStore | None = None) -> int:
        """`ragon-admin web public unlock <user>`: lifts the sign-in lockout (PW-43, PW-53)."""
        try:
            key = (store or PublicWebStore()).request_unlock(user)
        except (OSError, PublicRouteError) as error:
            print(f"Not unlocked: {error}")
            return EXIT_FAILED
        print(f"{key} is unlocked at its next sign-in from the internet")
        return EXIT_OK

    @staticmethod
    def _bar(user: str, barred: bool, store: PublicWebStore) -> int:
        try:
            changed = store.set_denied(user, barred)
        except PublicRouteError as error:
            print(f"Not changed: {error}")
            return EXIT_FAILED
        key = store.internet_key(user)
        if barred:
            print(f"{key} is barred from the internet" + ("" if changed else " already"))
        else:
            print(f"{key} may sign in from the internet" + ("" if changed else " already"))
        return EXIT_OK

    def schedule(self) -> int:
        """Arm scheduled renewal only while a public start is authorized."""
        if self.switch.close_if_airgapped() or self._current() is None:
            return EXIT_FAILED
        return EXIT_OK if self.timer.install() else EXIT_FAILED

    def renew(self) -> int:
        """The timer's run: close at `/airgapped on`, else renew when due and send a due notice."""
        if self.switch.close_if_airgapped():
            return EXIT_OK
        current = self._current()
        if current is None:
            return EXIT_OK
        name, staging = current
        outcome = self.certificate.renew_if_due(name, staging=staging)
        print(f"renewal for {name}: {outcome}")
        failed = outcome == OUTCOME_FAILED
        return EXIT_FAILED if self._send_notice(name, staging) is False or failed else EXIT_OK

    def _send_notice(self, name: str, staging: bool) -> bool:
        """True when no notice was due or it was stored and recorded; False when it could not be stored."""
        report = self.certificate.report(name, staging=staging)
        if report is None:
            return True
        due = [(report.notice, False), (report.caa_notice, True)]
        stored = [self._store_notice(name, staging, text, caa) for text, caa in due if text]
        return all(stored)

    def _store_notice(self, name: str, staging: bool, text: str, caa: bool) -> bool:
        failure = deliver(self.notice, self.certificate, (name, staging), text, caa=caa)
        if failure is not None:
            print(failure)
        return failure is None
